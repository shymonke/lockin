//! What the preview/monitoring loop tells the app about its camera: each failed capture, and the
//! first capture that succeeds after one (a reopened camera streaming again), so a failure stays
//! on screen exactly as long as the camera is failing.

use super::Msg;

#[derive(Default)]
pub(super) struct CameraStatus {
    failing: bool,
}

impl CameraStatus {
    pub(super) fn failed(&mut self, error: String) -> Msg {
        self.failing = true;
        Msg::Error(error)
    }

    pub(super) fn captured(&mut self) -> Option<Msg> {
        std::mem::take(&mut self.failing).then_some(Msg::Recovered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_failure_shows_until_a_capture_succeeds_again() {
        let mut status = CameraStatus::default();
        assert!(
            status.captured().is_none(),
            "a healthy camera sends no status"
        );
        // The first read fails ("Hardware MFT failed to start streaming due to lack of hardware
        // resources"), and so does the retry: each is reported, nothing clears it in between.
        for _ in 0..2 {
            assert!(
                matches!(status.failed("Camera read failed: x".into()), Msg::Error(e) if e == "Camera read failed: x")
            );
        }
        // The reopened camera streams: the failure is cleared once, not on every frame.
        assert!(matches!(status.captured(), Some(Msg::Recovered)));
        assert!(status.captured().is_none());
        // A later failure is reported again, and cleared again.
        assert!(matches!(
            status.failed("Camera unavailable: gone".into()),
            Msg::Error(_)
        ));
        assert!(matches!(status.captured(), Some(Msg::Recovered)));
    }
}
