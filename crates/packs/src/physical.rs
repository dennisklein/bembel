//! The Physical pack: sites, rooms, rows, racks, device types, devices,
//! ports and cables. See `design/primitives#physical-pack`.

use bembel_core::FieldType;
use bembel_engine::Pack;

/// The Physical pack. Its words have the team `physical`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Physical;

impl Pack for Physical {
    fn name(&self) -> &'static str {
        "physical"
    }

    fn team(&self) -> &'static str {
        "physical"
    }

    fn field_types(&self) -> &'static [FieldType] {
        &[FieldType::Units]
    }
}
