// Link this in place of the SDK to force callback overflow and a report during shutdown.
#include "dmcan.h"
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <cstring>
struct dmcan_context {};
struct dmcan_device_handle {};
dmcan_context ctx;
dmcan_device_handle dev;
dev_recv_callback rx;
dev_sent_callback tx;
dev_err_callback err;
bool running;
static const char *test = std::getenv("DM_TEST_TX");
static unsigned calls;
void dmcan_context_create(dmcan_context **c) { *c = &ctx; }
void dmcan_context_destroy(dmcan_context *) { assert(!running); }
void dmcan_get_sdk_version(dmcan_context *, uint32_t *n) { *n = 0x01010000; }
int dmcan_find_devices_with_type(dmcan_context *, dmcan_device_type_t type) {
    assert(type == USB2CANFD);
    return 1;
}
void dmcan_show_all_devices(dmcan_context *) {
    puts("Device index:0 Device Type:0 VID:0x34B7 PID:0x6877 S/N:0123456789ABCDEF0123456789ABCDEF");
}
bool dmcan_device_get(dmcan_context *, dmcan_device_handle **h, int i) {
    *h = &dev;
    return i == 0;
}
bool dmcan_device_open(dmcan_device_handle *) { return true; }
void dmcan_device_close(dmcan_device_handle *) { assert(!running); }
void dmcan_device_get_version(dmcan_device_handle *, char *p, size_t n) {
    snprintf(p, n, "simulated");
}
bool dmcan_device_get_channel_baudrate(dmcan_device_handle *, uint8_t ch,
                                       dmcan_channel_can_info_t *i) {
    i->channel = ch;
    i->canfd = !test;
    i->can_baudrate = 1000000;
    i->canfd_baudrate = 2000000;
    return ch == 0;
}
void dmcan_device_hook_recv_callback(dmcan_device_handle *, dev_recv_callback f) { rx = f; }
void dmcan_device_hook_sent_callback(dmcan_device_handle *, dev_sent_callback f) { tx = f; }
void dmcan_device_hook_err_callback(dmcan_device_handle *, dev_err_callback f) { err = f; }
bool dmcan_device_enable_channel(dmcan_device_handle *h, uint8_t ch) {
    assert(ch == 0 && rx && tx && err);
    running = true;
    if (test)
        return true;
    usb_rx_frame_t f{};
    f.head.canfd = f.head.ext = f.head.brs = f.head.esi = 1;
    f.head.dlc = 15;
    for (unsigned n = 0; n < 2060; ++n) {
        f.head.can_id = n;
        f.payload[63] = n;
        rx(h, &f);
    }
    return true;
}
bool dmcan_device_disable_channel(dmcan_device_handle *h, uint8_t ch) {
    assert(ch == 0 && running);
    running = false;
    if (test)
        return true;
    usb_rx_frame_t f{};
    f.head.dir = f.head.rtr = 1;
    f.head.dlc = 8;
    rx(h, &f);
    tx(h, &f);
    err(h, &f);
    return true;
}

// The scripted TX test uses run 0x123456. A failure must prevent a second submission.
bool dmcan_device_send_can(dmcan_device_handle *h, uint8_t ch, uint32_t id, bool fd, bool ext,
                           bool rtr, bool brs, uint8_t len, uint8_t *bytes) {
    assert(test && running && ch == 0 && id == 0x5a2 && !fd && !brs && !rtr);
    bool vectors = std::strcmp(test, "vectors") == 0;
    assert(calls < (vectors ? 18u : 1u));
    assert(ext == (calls >= 9) && len == (vectors ? calls % 9 : 8));
    uint8_t challenge[] = {'V', 'L', 'T', '1', 0x56, 0x34, 0x12, 0};
    uint8_t vector[] = {uint8_t(0x56 ^ calls), 0x34, 0x12, 0, 'V', 'L', 'T', '1'};
    assert(!std::memcmp(bytes, vectors ? vector : challenge, len));
    ++calls;
    usb_rx_frame_t f{};
    f.head.can_id = id;
    f.head.ext = ext;
    f.head.dlc = len;
    std::memcpy(f.payload, bytes, len);
    if (!std::strcmp(test, "refused"))
        return false;
    if (!std::strcmp(test, "missing"))
        return true;
    if (!std::strcmp(test, "wrong"))
        f.payload[0] ^= 1;
    if (!std::strcmp(test, "error"))
        err(h, &f);
    else
        tx(h, &f);
    return true;
}
