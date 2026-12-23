// Process boundary for the DM Device SDK 1.1.0 packed C++ ABI. One process,
// one single-channel USB2CANFD. Only the fixed bench request can send frames.
#include "dmcan.h"
#include <algorithm>
#include <array>
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <thread>
#ifdef _WIN32
#define NOMINMAX
#include <windows.h>
#include <io.h>
#define dup _dup
#define dup2 _dup2
#define close _close
#define fileno _fileno
#else
#include <poll.h>
#include <unistd.h>
#endif

using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
using Count = unsigned long long;
static volatile std::sig_atomic_t interrupted;
static Clock::time_point start;
static Count now_us() {
    return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - start).count();
}

// The SDK owns the callback memory. Only copy here, never write to a pipe
// while holding the queue lock. Associate overflow with the next survivor.
struct Entry {
    Count us, lost;
    const char *kind;
    usb_rx_frame_t frame;
};
static std::mutex lock;
static std::array<Entry, 2048> entries;
static size_t head, size;
static Count lost;
static bool accepting;

static void push(const char *kind, const usb_rx_frame_t *frame) {
    std::lock_guard<std::mutex> guard(lock);
    if (!accepting)
        return;
    if (size == entries.size()) {
        ++lost;
        return;
    }
    auto &e = entries[(head + size++) % entries.size()];
    e.us = now_us();
    e.lost = lost;
    lost = 0;
    e.kind = kind;
    if (frame)
        e.frame = *frame;
}
static void receive(dmcan_device_handle *, usb_rx_frame_t *f) {
    if (f && f->head.channel == 0)
        push(f->head.dir ? "echo" : "rx", f);
}
static void sent(dmcan_device_handle *, usb_rx_frame_t *f) {
    if (f && f->head.channel == 0)
        push("sent", f);
}
static void error(dmcan_device_handle *, usb_rx_frame_t *) { push("error", nullptr); }

static bool pop(Entry &e) {
    std::lock_guard<std::mutex> guard(lock);
    if (!size)
        return false;
    e = entries[head];
    head = (head + 1) % entries.size();
    --size;
    return true;
}

static void report(const Entry &e) {
    if (e.lost)
        std::printf("lost %llu %llu\n", e.us, e.lost);
    std::printf("%s %llu", e.kind, e.us);
    if (std::strcmp(e.kind, "rx") == 0 || std::strcmp(e.kind, "echo") == 0) {
        auto h = e.frame.head;
        unsigned flags = h.ext | (h.rtr << 1) | (h.canfd << 2) | (h.brs << 3) | (h.esi << 4);
        constexpr unsigned lengths[] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64};
        unsigned n = h.rtr ? 0 : h.canfd ? lengths[h.dlc] : std::min(8u, unsigned(h.dlc));
        char bytes[129]{};
        constexpr char hex[] = "0123456789abcdef";
        for (unsigned i = 0; i < n; ++i) {
            auto b = e.frame.payload[i];
            bytes[i * 2] = hex[b >> 4];
            bytes[i * 2 + 1] = hex[b & 15];
        }
        std::printf(" %u %u %u %s", unsigned(h.can_id), flags, unsigned(h.dlc), n ? bytes : "-");
    }
    std::putchar('\n');
}

static bool stopped() {
    if (interrupted)
        return true;
#ifdef _WIN32
    DWORD bytes = 0;
    return !PeekNamedPipe(GetStdHandle(STD_INPUT_HANDLE), nullptr, 0, nullptr, &bytes, nullptr) ||
           bytes;
#else
    pollfd input{STDIN_FILENO, POLLIN, 0};
    return poll(&input, 1, 0) != 0;
#endif
}

static bool timing(dmcan_device_handle *d, dmcan_channel_can_info_t &info) {
    info = {};
    return dmcan_device_get_channel_baudrate(d, 0, &info) && !info.channel && info.can_baudrate &&
           (!info.canfd || info.canfd_baudrate);
}

static int fail(const char *reason) {
    std::printf("fail %s\n", reason);
    return 1;
}

// A separate request on a dedicated connection. No caller-supplied IDs,
// payloads, rates, periodic sends or SDK queue operations.
struct Bench {
    unsigned run;
    bool vectors;
};

static const char *transmit(dmcan_device_handle *d, Bench bench) {
    const unsigned count = bench.vectors ? 18 : 1;
    auto next = Clock::now();
    for (unsigned i = 0; i < count; ++i) {
        while (!stopped() && Clock::now() < next)
            std::this_thread::sleep_for(1ms);
        if (stopped())
            return "interrupted";
        Entry e;
        if (pop(e))
            return "unexpected_traffic";
        const bool ext = i >= 9;
        const unsigned len = bench.vectors ? i % 9 : 8;
        uint8_t bytes[64]{};
        std::memcpy(bytes + (bench.vectors ? 4 : 0), "VLT1", 4);
        for (unsigned n = 0; n < 4; ++n)
            bytes[(bench.vectors ? 0 : 4) + n] = bench.run >> (8 * n);
        bytes[0] ^= i;
        if (!dmcan_device_send_can(d, 0, 0x5a2, false, ext, false, false, len, bytes))
            return "send_refused";
        next = Clock::now() + 20ms;
        // Never resubmit, even on ambiguous USB failure. Only advance after
        // the SDK reports this exact frame. The board checks actual delivery.
        auto until = Clock::now() + 750ms;
        while (!pop(e)) {
            if (stopped() || Clock::now() >= until)
                return "send_unconfirmed";
            std::this_thread::sleep_for(1ms);
        }
        if (!std::strcmp(e.kind, "error"))
            return "bus_error";
        if (e.lost || std::strcmp(e.kind, "sent") != 0)
            return "unexpected_traffic";
        auto h = e.frame.head;
        if (h.can_id != 0x5a2 || h.ext != ext || h.canfd || h.rtr || h.dlc != len ||
            std::memcmp(bytes, e.frame.payload, len))
            return "wrong_completion";
        report(e);
        if (std::fflush(stdout))
            return "output_closed";
    }
    return nullptr;
}

static int channel(dmcan_device_handle *d, unsigned ms, unsigned nominal, unsigned data,
                   const Bench *bench = nullptr) {
    auto matches = [&]() {
        dmcan_channel_can_info_t info{};
        return timing(d, info) && info.can_baudrate == nominal && info.canfd == bool(data) &&
               (!data || info.canfd_baudrate == data);
    };
    if (!matches() || stopped())
        return fail("timing_unconfirmed");
    dmcan_device_hook_recv_callback(d, receive);
    dmcan_device_hook_sent_callback(d, sent);
    dmcan_device_hook_err_callback(d, error);
    start = Clock::now();
    {
        std::lock_guard<std::mutex> guard(lock);
        accepting = true;
    }
    bool enabled = dmcan_device_enable_channel(d, 0);
    // Check for other traffic before starting an isolated bench pattern.
    if (bench && enabled)
        std::this_thread::sleep_for(200ms);
    bool valid = enabled && matches();
    if (valid) {
        std::puts("started");
        valid = std::fflush(stdout) == 0;
    }
    const char *failure = valid && bench ? transmit(d, *bench) : nullptr;
    auto deadline = Clock::now() + std::chrono::milliseconds(ms);
    auto check = start + 1s;
    while (!bench && valid && !stopped() && Clock::now() < deadline) {
        if (Clock::now() >= check) {
            valid = matches();
            check = Clock::now() + 1s;
            if (!valid)
                break;
        }
        Entry e;
        unsigned n = 0;
        while (n < 128 && pop(e)) {
            report(e);
            ++n;
        }
        if (!n)
            std::this_thread::sleep_for(1ms);
        else if (std::fflush(stdout))
            break;
    }
    bool disabled = dmcan_device_disable_channel(d, 0);
    {
        std::lock_guard<std::mutex> guard(lock);
        accepting = false;
    }
    if (valid) {
        Entry e;
        while (pop(e))
            report(e);
    }
    if (valid && lost)
        std::printf("lost %llu %llu\n", now_us(), lost);
    if (!disabled)
        return fail("disable_failed");
    if (!enabled)
        return fail("enable_failed");
    if (!valid)
        return fail("timing_lost");
    if (failure)
        return fail(failure);
    std::puts("done");
    return 0;
}

static int inspect(dmcan_device_handle *d, const char *serial) {
    char version[256]{};
    dmcan_channel_can_info_t info{};
    // A successful SDK call immediately after open can return all zeros.
    bool confirmed = false;
    for (int i = 0; i < 5; ++i) {
        std::this_thread::sleep_for(200ms);
        dmcan_device_get_version(d, version, sizeof(version) - 1);
        confirmed = timing(d, info) && version[0];
        if (confirmed)
            break;
    }
    if (!confirmed)
        return fail("timing_unconfirmed");
    version[std::strcspn(version, "\r\n")] = 0;
    std::printf("dm2 %s %u %u %s\n", serial, info.can_baudrate,
                info.canfd ? info.canfd_baudrate : 0, version);
    std::fflush(stdout);
    char cmd[96];
    unsigned ms, nominal, data;
    if (!std::fgets(cmd, sizeof cmd, stdin))
        return 0;
    if (std::strncmp(cmd, "bench ", 6) == 0) {
        char target[33]{}, pattern[10]{};
        char number[7]{};
        int end = 0;
        if (std::sscanf(cmd, "bench %32[0-9A-Fa-f] %6[0-9a-f] %9[a-z]%n",
                        target, number, pattern, &end) != 3 ||
            std::strcmp(cmd + end, "\n") || std::strcmp(target, serial) ||
            std::strlen(number) != 6 || !std::strcmp(number, "000000") ||
            (std::strcmp(pattern, "challenge") && std::strcmp(pattern, "vectors")))
            return fail("invalid_request");
        unsigned run = 0;
        std::sscanf(number, "%x", &run);
        Bench bench{run, std::strcmp(pattern, "vectors") == 0};
        return channel(d, 0, 1000000, 0, &bench);
    }
    if (std::sscanf(cmd, "read_only %u %u %u", &ms, &nominal, &data) != 3 || !ms || ms > 60000 ||
        !nominal)
        return fail("invalid_request");
    return channel(d, ms, nominal, data);
}

// SDK 1.1 exposes the USB serial only through its device listing. Refuse
// ambiguity or an unfamiliar listing rather than selecting by index alone.
static bool identity(dmcan_context *ctx, char *serial) {
    FILE *file = std::tmpfile();
    if (!file)
        return false;
    int out = dup(fileno(stdout));
    if (out < 0 || dup2(fileno(file), fileno(stdout)) < 0)
        return false;
    dmcan_show_all_devices(ctx);
    std::fflush(stdout);
    if (dup2(out, fileno(stdout)) < 0)
        return false;
    close(out);
    std::rewind(file);
    char line[512]{};
    int end = 0;
    bool ok =
        std::fgets(line, sizeof line, file) &&
        std::sscanf(line, "Device index:0 Device Type:0 VID:0x34B7 PID:0x6877 S/N:%32[0-9A-Fa-f]%n",
                    serial, &end) == 1 &&
        std::strlen(serial) == 32 && std::strspn(line + end, " \r\n") == std::strlen(line + end) &&
        std::fgetc(file) == EOF;
    std::fclose(file);
    return ok;
}

int main() {
    std::signal(SIGINT, [](int) { interrupted = 1; });
#ifndef _WIN32
    std::signal(SIGPIPE, SIG_IGN);
#endif
    dmcan_context *ctx = nullptr;
    dmcan_context_create(&ctx);
    if (!ctx)
        return fail("context");
    unsigned sdk = 0;
    dmcan_get_sdk_version(ctx, &sdk);
    int result = 0;
    int n = dmcan_find_devices_with_type(ctx, USB2CANFD);
    dmcan_device_handle *d = nullptr;
    char serial[33]{};
    if (sdk != 0x01010000)
        result = fail("sdk_version");
    else if (n < 0)
        result = fail("enumeration");
    else if (!n)
        std::puts("none");
    else if (n != 1)
        result = fail("ambiguous");
    else if (!identity(ctx, serial))
        result = fail("identity");
    else if (!dmcan_device_get(ctx, &d, 0) || !d || !dmcan_device_open(d))
        result = fail("open");
    else {
        result = inspect(d, serial);
        dmcan_device_close(d);
    }
    dmcan_context_destroy(ctx);
    return result;
}
