//! Qualified N42 preparation paths; an untested build must not inherit iOS 10 system or kernel edits.
use crate::entry::Entry;
use crate::error::Result;

/// The two N42 builds with separate preparation behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Ios6,
    Ios10,
}

impl Profile {
    /// Refuse a mismatched version/build instead of selecting edits by major version alone.
    pub fn for_entry(entry: &Entry) -> Result<Self> {
        match (entry.board.as_str(), entry.product_type.as_str(), entry.version.as_str(), entry.build.as_str()) {
            ("n42ap", "iPhone5,2", "6.1.4", "10B350") => Ok(Self::Ios6),
            ("n42ap", "iPhone5,2", "10.3.4", "14G61") => Ok(Self::Ios10),
            _ => Err(crate::unsupported!("{}: no qualified N42 preparation profile", entry.id)),
        }
    }

    /// Restore boot arguments; the iOS 6 kernel and its trust tables remain original.
    pub fn restore_args(self) -> &'static str {
        match self {
            Self::Ios6 => {
                "serial=3 debug=0x8 amfi_allow_any_signature=1 cs_enforcement_disable=1 amfi_get_out_of_my_way=1"
            }
            Self::Ios10 => crate::n42_recipe::A6_BOOT_ARGS,
        }
    }

    /// The iOS 6 launchd cache override needs its native code-signing policy switch.
    pub fn boot_args(self) -> &'static str {
        match self {
            Self::Ios6 => {
                "serial=3 debug=0x8 amfi_allow_any_signature=1 cs_enforcement_disable=1 amfi_get_out_of_my_way=1 launchctl_enforce_codesign=1 rd=disk0s1"
            }
            Self::Ios10 => crate::n42_recipe::BOOT_ARGS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_refuse_cross_build_edits() {
        let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Portable/firmware/firmware-catalog.json");
        let mut e = Entry::load_from_catalog(&catalog, "n42ap-14G61").unwrap();
        assert_eq!(Profile::for_entry(&e).unwrap(), Profile::Ios10);
        e.version = "6.1.4".into();
        assert!(Profile::for_entry(&e).is_err());
        e.build = "10B350".into();
        assert_eq!(Profile::for_entry(&e).unwrap(), Profile::Ios6);
        e.product_type = "iPhone5,1".into();
        assert!(Profile::for_entry(&e).is_err());
        assert_eq!(Profile::Ios10.boot_args(), crate::n42_recipe::BOOT_ARGS);
        assert!(!Profile::Ios6.boot_args().contains("enable-hsic"));
    }
    use std::path::Path;
}
