volatile float reading = 1.0f;
extern volatile float alias __attribute__((alias("reading")));
static volatile float duplicate;
float sample(void) { return duplicate; }
volatile int count;
const float calibration = 1.0f;
struct __attribute__((packed)) Packed { char flag; float gain; };
volatile struct Packed packed __attribute__((aligned(4)));
union Alternative { float gain; unsigned bits; };
volatile union Alternative choice;
struct Bits { unsigned flag : 1; float current; };
volatile struct Bits flags;
typedef float Coefficient;
volatile Coefficient history[3];

volatile float history_sum;
float integrate(float x) {
    static volatile float history_sum;
    history_sum += x;
    return history_sum;
}
float twice(float x) { return integrate(x) + integrate(x); }

volatile _Bool ready;
volatile signed char direction;
volatile unsigned short ticks;
volatile short delta;
