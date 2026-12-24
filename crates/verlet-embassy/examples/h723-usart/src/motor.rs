//! A 1 kHz plant in RAM. The default step matches the desktop PI demo.

pub const TRIAL_MS: u32 = 1500;

#[derive(Default)]
pub struct Motor {
    pub speed: f32,
    pub drive: f32,
    pub trial: u32,
    pub initial: [f32; 3],
    pub changed: bool,
    elapsed: u32,
    integral: f32,
}

impl Motor {
    pub fn step(&mut self, settings: [f32; 3]) {
        if self.elapsed == 0 {
            self.trial = self.trial.wrapping_add(1);
            self.initial = settings;
            self.changed = false;
            self.integral = 0.0;
            self.speed = 0.0;
            self.drive = 0.0;
        } else {
            self.changed |= self.initial != settings;
            let [kp, ki, command] = settings;
            let error = command - self.speed;
            let demand = kp * error + self.integral;
            if (demand < 20.0 || error < 0.0) && (demand > -20.0 || error > 0.0) {
                self.integral += ki * error * 0.001;
            }
            self.drive = demand.clamp(-20.0, 20.0);
            self.speed += (self.drive - self.speed) * 0.005;
        }
        self.elapsed = (self.elapsed + 1) % TRIAL_MS;
    }
}
