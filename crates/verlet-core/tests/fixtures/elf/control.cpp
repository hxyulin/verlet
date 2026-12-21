namespace drive {
template <class T, int N> struct Loop {
    static T state;
};
template <class T, int N> T Loop<T, N>::state = 1;
template struct Loop<float, 4>;
namespace internal {
volatile float gain;
}
}
static volatile float duplicate;
extern "C" float update() { return duplicate; }

struct Motor {
    float step(float x) {
        static volatile float last;
        last = x;
        return last;
    }
};
extern "C" float advance(float x) { return Motor().step(x); }
