#include "shared.hpp"

float sample() {
    return drive::Loop<float>::state + drive::gain + drive::settings.kp;
}
