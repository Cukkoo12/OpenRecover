//! Remaining-time estimate from how fast the running stage has moved.

/// Seen this long and moved this far before anything is promised.
const MIN_SECONDS: f64 = 5.0;
const MIN_FRACTION: f64 = 0.01;

#[derive(Default)]
pub(super) struct Eta {
    stage: String,
    /// Time and fraction when the stage was first seen. A resumed scan starts
    /// part of the way through, so speed is measured from here, not from 0.
    from: Option<(f64, f32)>,
    last: f32,
}

impl Eta {
    /// Seconds left in `stage` at `fraction` (0..=1), seen at `now` seconds.
    pub(super) fn seconds_left(&mut self, stage: &str, fraction: f32, now: f64) -> Option<u64> {
        if stage != self.stage || fraction < self.last || self.from.is_none() {
            self.stage = stage.to_string();
            self.from = Some((now, fraction));
        }
        self.last = fraction;
        let (since, start) = self.from?;
        let (spent, moved) = (now - since, f64::from(fraction - start));
        (spent >= MIN_SECONDS && moved >= MIN_FRACTION && fraction < 1.0)
            .then(|| (spent * f64::from(1.0 - fraction) / moved).round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::Eta;

    #[test]
    fn measures_from_where_the_stage_was_first_seen() {
        let mut eta = Eta::default();
        // A resumed scan: already 50% done when first seen.
        assert_eq!(eta.seconds_left("carve", 0.50, 100.0), None);
        assert_eq!(eta.seconds_left("carve", 0.505, 102.0), None);
        // 10% in 20 s: the other 40% takes 80 s.
        assert_eq!(eta.seconds_left("carve", 0.60, 120.0), Some(80));
        // A new stage starts over.
        assert_eq!(eta.seconds_left("tree", 0.10, 121.0), None);
    }
}
