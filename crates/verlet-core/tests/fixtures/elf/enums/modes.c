// Short enums, as in the Arm embedded ABI. MODE_ACTIVE repeats a tag.
enum Mode { MODE_IDLE, MODE_RUN, MODE_FAULT = 200, MODE_ACTIVE = MODE_RUN };
enum Fault { FAULT_BUS = -2, FAULT_NONE = 0, FAULT_HOT = 100 };
enum Wide { WIDE_LOW = -1, WIDE_HIGH = 100000 };
struct Axis { float angle; enum Mode mode; };
struct Packed { enum Mode mode : 3; };

volatile enum Mode mode;
volatile enum Fault fault;
volatile enum Wide wide;
volatile struct Axis axes[2];
volatile struct Packed packed_mode;
