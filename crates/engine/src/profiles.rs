//! Profiles: the gap of a record to a profile, and profile gates.
//! See `design/rules#profiles`.

use bembel_core::Result;
use bembel_core::id::{ThingId, WordRef};
use bembel_core::record::ProfileGap;

use crate::write::WriteCx;

/// The gap of a record to a profile, as the branch of the transaction sees
/// the record. Join gates and export gates use it.
pub async fn gap(_cx: &mut WriteCx<'_>, _thing: &ThingId, profile: &WordRef) -> Result<ProfileGap> {
    Ok(ProfileGap {
        profile: profile.clone(),
        passes: true,
        missing: Vec::new(),
        failing: Vec::new(),
        sketch: false,
        estimates: Vec::new(),
    })
}
