namespace drive {
enum class State : short { Stop = -300, Go = 300 };
enum class Limit : bool { Clear, Hit };
enum class Serial : unsigned long long { First = 1, Last = 0xffffffffffffffff };
enum class Opaque : unsigned char;
volatile State state;
volatile Limit limit;
volatile Serial serial;
volatile Opaque opaque;
}
