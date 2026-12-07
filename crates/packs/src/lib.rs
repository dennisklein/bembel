//! The packs of the binary. See `design/primitives#packs`.

use std::sync::Arc;

use bembel_engine::{Pack, PackRegistry};

pub mod int_pool;
pub mod network;
pub mod overlay;
pub mod physical;
pub mod spans;

pub use network::Network;
pub use physical::Physical;

/// All packs, in the order of the registry.
pub fn all() -> Vec<Arc<dyn Pack>> {
    vec![Arc::new(Network), Arc::new(Physical)]
}

/// The pack registry of the binary.
pub fn registry() -> PackRegistry {
    PackRegistry::new(all())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bembel_core::FieldType;

    #[test]
    fn each_pack_type_has_its_pack() {
        let packs = registry();
        assert_eq!(packs.names().collect::<Vec<_>>(), ["network", "physical"]);
        assert_eq!(packs.functions().len(), 9);
        assert!(packs.export_source("bind").is_some());
        assert!(packs.export_source("kea-dhcp4").is_some());
        assert!(packs.export_source("kea-dhcp6").is_some());
        assert!(packs.export_source("git").is_none());
        for ty in FieldType::ALL {
            if let Some(name) = ty.pack() {
                let pack = packs.get(name).expect("pack");
                assert!(pack.field_types().contains(ty), "{ty} in {name}");
            }
        }
    }
}
