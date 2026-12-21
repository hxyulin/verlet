// The three banks exceed the 10,000-result member search budget.
typedef struct { float samples[64]; } Row;
typedef struct { Row rows[64]; } Bank;
volatile Bank logs[3];
volatile float history[5000];
volatile unsigned heartbeat;
