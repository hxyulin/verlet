// Startup, nested calls, an inlined callee, a fault handler that makes a call,
// and an assembly function without call frame information.
volatile int input;
volatile int output;

static inline __attribute__((always_inline)) int divide(int a, int b) {
    return a / b;
}

__attribute__((noinline)) int control(int target) {
    int before = input;
    int value = divide(target, before);
    output = value;
    return value + before;
}

__attribute__((noinline)) int update(int target) {
    volatile int history[4];
    history[0] = control(target);
    history[1] = control(target + 1);
    return history[0] + history[1];
}

__attribute__((noreturn)) void Reset(void) {
    for (;;) output = update(input);
}

__attribute__((noinline)) void record(int code) {
    output = code;
}

void HardFault(void) {
    record(3);
    record(4);
}

__asm__(".text\n.thumb_func\n.global opaque\n.type opaque,%function\n"
        "opaque:\n nop\n bx lr\n.size opaque, . - opaque\n");
