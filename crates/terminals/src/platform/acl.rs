//! What makes a Windows access list private, as values: read on Windows,
//! decided and tested everywhere.

/// `ACCESS_ALLOWED_ACE_TYPE`.
pub const ALLOW: u8 = 0;
/// `ACCESS_DENIED_ACE_TYPE`.
pub const DENY: u8 = 1;
/// `INHERIT_ONLY_ACE`: the entry is only passed on to children.
pub const INHERIT_ONLY: u8 = 0x08;

/// The local SYSTEM account, `S-1-5-18`.
pub const SYSTEM_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

/// One entry of an access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    /// The ACE type: [`ALLOW`], [`DENY`] or another (object, callback,
    /// audit) entry.
    pub kind: u8,
    /// The ACE flags; only [`INHERIT_ONLY`] matters here.
    pub flags: u8,
    /// The access it allows or denies.
    pub mask: u32,
    /// Whom it names, as SID bytes (empty for entries that carry none).
    pub sid: Vec<u8>,
}

/// Whether an object with this access list is private to `me`: nobody but
/// `me` and SYSTEM is allowed anything. `None` is a missing (null) list,
/// which allows everyone everything. Denials narrow access, so any may
/// stand; entries only passed on to children do not apply. An allowing
/// entry of a kind not read here is not trusted.
pub fn private_to(acl: Option<&[Ace]>, me: &[u8]) -> bool {
    let Some(aces) = acl else { return false };
    !me.is_empty()
        && aces
            .iter()
            .filter(|a| a.flags & INHERIT_ONLY == 0 && a.kind != DENY)
            .all(|a| a.mask == 0 || (a.kind == ALLOW && (a.sid == me || a.sid == SYSTEM_SID)))
}

/// The security descriptor (SDDL) for a private object: owned by the user
/// whose SID string is `me`, with a protected list allowing `me` and SYSTEM
/// everything. A folder passes both entries on to what is made in it.
pub fn private_sddl(me: &str, folder: bool) -> String {
    let inherit = if folder { "OICI" } else { "" };
    format!("O:{me}D:P(A;{inherit};GA;;;{me})(A;{inherit};GA;;;SY)")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: [u8; 16] = [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 7, 0, 0, 0];
    const OTHER: [u8; 16] = [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 8, 0, 0, 0];
    /// `S-1-1-0`, Everyone.
    const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];

    fn ace(kind: u8, flags: u8, sid: &[u8]) -> Ace {
        Ace {
            kind,
            flags,
            mask: 0x1F_01FF,
            sid: sid.to_vec(),
        }
    }

    #[test]
    fn only_me_and_system_may_be_allowed() {
        let mine = [ace(ALLOW, 0, &ME), ace(ALLOW, 0, &SYSTEM_SID)];
        assert!(private_to(Some(&mine), &ME));
        assert!(private_to(Some(&mine[..1]), &ME));
        assert!(private_to(Some(&[]), &ME), "an empty list allows nobody");
        for stranger in [&OTHER[..], &EVERYONE[..]] {
            let mut open = mine.to_vec();
            open.push(ace(ALLOW, 0, stranger));
            assert!(!private_to(Some(&open), &ME));
        }
    }

    #[test]
    fn a_missing_list_allows_everyone() {
        assert!(!private_to(None, &ME));
    }

    #[test]
    fn denials_and_entries_for_children_only_do_not_open_it() {
        let list = [
            ace(ALLOW, 0, &ME),
            ace(DENY, 0, &EVERYONE),
            ace(ALLOW, INHERIT_ONLY, &OTHER),
        ];
        assert!(private_to(Some(&list), &ME));
    }

    #[test]
    fn an_unknown_allowing_entry_is_not_trusted() {
        let list = [ace(ALLOW, 0, &ME), ace(9, 0, &ME)];
        assert!(!private_to(Some(&list), &ME), "a callback entry for me");
        let mut nothing = ace(9, 0, &OTHER);
        nothing.mask = 0;
        assert!(private_to(Some(&[ace(ALLOW, 0, &ME), nothing]), &ME));
    }

    #[test]
    fn nobody_read_is_nobody_private() {
        assert!(!private_to(Some(&[ace(ALLOW, 0, &[])]), &[]));
    }

    #[test]
    fn the_descriptor_names_me_and_system_and_folders_pass_it_on() {
        assert_eq!(
            private_sddl("S-1-5-21-7", false),
            "O:S-1-5-21-7D:P(A;;GA;;;S-1-5-21-7)(A;;GA;;;SY)"
        );
        assert_eq!(
            private_sddl("S-1-5-21-7", true),
            "O:S-1-5-21-7D:P(A;OICI;GA;;;S-1-5-21-7)(A;OICI;GA;;;SY)"
        );
    }
}
