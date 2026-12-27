//! Things that move: springs, which stay smooth when their goal changes half way, and timed curves.

/// Follows a goal like a weight on a spring with just enough damping not to swing past it much.
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub at: f32,
    speed: f32,
}

impl Spring {
    pub const fn new(at: f32) -> Self {
        Self { at, speed: 0.0 }
    }

    /// Moves towards `goal`. A higher `pace` arrives sooner: 300 is calm, 900 is snappy.
    /// Returns whether it is still moving.
    pub fn follow(&mut self, goal: f32, pace: f32, seconds: f32) -> bool {
        let damping = 1.75 * pace.sqrt();
        // Small steps, so a long gap between two pictures cannot make it explode.
        let steps = (seconds / 0.004).ceil().clamp(1.0, 60.0);
        let dt = seconds.min(0.24) / steps;
        for _ in 0..steps as usize {
            self.speed += ((goal - self.at) * pace - self.speed * damping) * dt;
            self.at += self.speed * dt;
        }
        if (goal - self.at).abs() < 0.0008 && self.speed.abs() < 0.01 {
            *self = Self::new(goal);
        }
        self.is_moving(goal)
    }

    pub fn is_moving(&self, goal: f32) -> bool {
        self.at != goal || self.speed != 0.0
    }
}

/// How far something that began at `begin` and takes `length` seconds is at `now`, 0..1.
pub fn progress(now: f64, begin: f64, length: f64) -> f32 {
    ((now - begin) / length).clamp(0.0, 1.0) as f32
}

/// Fast at first, then settles.
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Starts and ends gently.
pub fn ease_both(t: f32) -> f32 {
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (2.0 - 2.0 * t).powi(3) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spring_arrives_and_stops() {
        let mut spring = Spring::new(0.0);
        let mut highest: f32 = 0.0;
        let mut frames = 0;
        while spring.follow(1.0, 600.0, 1.0 / 60.0) {
            highest = highest.max(spring.at);
            frames += 1;
            assert!(frames < 60, "it takes longer than a second");
        }
        assert_eq!(spring.at, 1.0);
        assert!(highest < 1.03);
    }

    #[test]
    fn a_long_pause_does_no_harm() {
        let mut spring = Spring::new(0.0);
        spring.follow(1.0, 900.0, 30.0);
        assert!(spring.at.is_finite() && (0.0..=1.1).contains(&spring.at));
    }

    #[test]
    fn curves_start_and_end_where_they_should() {
        for curve in [ease_out, ease_both] {
            assert_eq!((curve(0.0), curve(1.0)), (0.0, 1.0));
        }
        assert_eq!(progress(5.0, 4.0, 2.0), 0.5);
    }
}
