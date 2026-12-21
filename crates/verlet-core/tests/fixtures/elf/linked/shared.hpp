namespace drive {
template<class T> struct Loop { static T state; };
template<class T> T Loop<T>::state = 1;
inline volatile float gain = 2;
struct Tuning { float kp; unsigned count; };
inline volatile Tuning settings = {3, 4};
}
