use crate::accept::MediaRange;

impl MediaRange<'_> {
    /// How specifically this range names `media_type` (a lowercase `type/subtype`): `3` for the
    /// type itself, `2` for `type/*`, `1` for `*/*`, `None` when the range does not cover it.
    pub fn specificity(&self, media_type: &str) -> Option<u8> {
        if self.essence == media_type {
            return Some(3);
        }
        if self.essence == "*/*" {
            return Some(1);
        }
        let (kind, _) = media_type.split_once('/')?;
        let (range_kind, sub) = self.essence.split_once('/')?;
        (sub == "*" && range_kind == kind).then_some(2)
    }
}
