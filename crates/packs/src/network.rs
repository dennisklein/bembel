//! The Network pack: prefixes, ranges, addresses, VLANs, DNS zones and
//! records, DHCP scopes. See `design/primitives#network-pack`.

use bembel_core::FieldType;
use bembel_engine::Pack;

/// The Network pack. Its words have the team `network`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Network;

impl Pack for Network {
    fn name(&self) -> &'static str {
        "network"
    }

    fn team(&self) -> &'static str {
        "network"
    }

    fn field_types(&self) -> &'static [FieldType] {
        &[FieldType::Ip, FieldType::Cidr, FieldType::Mac]
    }
}
