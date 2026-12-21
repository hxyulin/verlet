#include "shared.hpp"

namespace drive { static volatile float trim = 5; }
namespace { volatile float bias = 6; }
static volatile float scale = 7;

extern float sample();
extern "C" float filter(float);
extern "C" float entry() {
    return filter(sample() + drive::Loop<float>::state + drive::gain
                  + drive::settings.kp + drive::trim + bias + scale);
}
