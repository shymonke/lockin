//! Presence, not attention. Pauses on the first usable negative person detection.
#[derive(Default, Debug)]
pub struct Gate {
    last_l2: Option<f64>,
    started: Option<f64>,
}
impl Gate {
    pub fn active(&self) -> bool {
        self.started.is_some()
    }
    pub fn elapsed(&self, now: f64) -> u64 {
        self.started.map_or(0, |s| (now - s).max(0.0) as u64)
    }
    pub fn stale(&self, now: f64) -> bool {
        self.last_l2.is_some_and(|t| now - t > 15.0)
    }
    pub fn last_verified(&self, now: f64) -> f64 {
        self.last_l2.unwrap_or(now).min(now)
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn sample(&mut self, now: f64, face: bool, person: Option<bool>) {
        if face || person == Some(true) {
            self.reset();
            return;
        }
        if self.stale(now) {
            self.reset();
        }
        if person == Some(false) {
            self.last_l2 = Some(now);
            self.started.get_or_insert(now);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirm_then_resume_with_book_or_face() {
        let mut p = Gate::default();
        p.sample(0., false, None);
        p.sample(3., false, Some(false));
        assert!(p.active());
        p.sample(4., true, None);
        p.sample(7., false, Some(false));
        assert!(p.active());
        p.sample(10., false, Some(false));
        assert!(p.active());
        p.sample(13., false, None);
        assert_eq!(p.elapsed(14.), 7);
        p.sample(15., false, Some(true));
        assert!(!p.active());
    }
    #[test]
    fn sparse_or_failed_checks_are_not_absence() {
        let mut p = Gate::default();
        p.sample(1., false, None);
        p.sample(18., false, None);
        assert!(!p.active());
        p.sample(21., false, Some(false));
        assert!(p.active());
        assert!(p.stale(37.));
        assert_eq!(p.last_verified(37.), 21.);
    }
}
