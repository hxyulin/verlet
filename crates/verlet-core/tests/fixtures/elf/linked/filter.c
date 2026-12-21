__attribute__((section(".vectors"))) unsigned vectors[4] = {1};
volatile float discarded = 9;
volatile float state = 8;

__attribute__((section(".RamFunc"))) float filter(float input) {
    static volatile float state;
    state += input;
    return state;
}
