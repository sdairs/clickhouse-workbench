use super::*;

const READ: StatementClass = StatementClass::Read;
const DATA: StatementClass = StatementClass::Write(WriteKind::Data);
const DDL: StatementClass = StatementClass::Write(WriteKind::Ddl);
const DROP: StatementClass = StatementClass::Destructive("DROP TABLE");
const ADMIN: StatementClass = StatementClass::Admin("SYSTEM");
const UNKNOWN: StatementClass = StatementClass::Unknown;
const CLASSES: [StatementClass; 6] = [READ, DATA, DDL, DROP, ADMIN, UNKNOWN];
const UNLOCKED: Unlock = Unlock::Unlocked { at: 12.5 };

fn run(readonly: bool) -> RunVerdict {
    RunVerdict::Run { readonly }
}

/// Every cell of prod × unlock × class × transport.
#[test]
fn check_run_covers_the_whole_matrix() {
    for prod in [false, true] {
        for unlock in [Unlock::Locked, UNLOCKED] {
            for class in CLASSES {
                for settings in [false, true] {
                    let got = check_run(prod, &unlock, &class, settings);
                    let want = match (prod, unlock.is_unlocked(), class, settings) {
                        (false, _, StatementClass::Destructive(_), _) => RunVerdict::NeedsConfirm {
                            class,
                            level: Confirmation::Simple,
                        },
                        (false, ..) => run(false),
                        (true, false, StatementClass::Read, _) => run(true),
                        (true, true, StatementClass::Read, _) => run(false),
                        (true, true, StatementClass::Destructive(_), _) => {
                            RunVerdict::NeedsConfirm {
                                class,
                                level: Confirmation::TypedName,
                            }
                        }
                        (true, true, _, _) => RunVerdict::Warn {
                            class,
                            readonly: false,
                        },
                        (true, false, _, true) => RunVerdict::Warn {
                            class,
                            readonly: true,
                        },
                        (true, false, _, false) => RunVerdict::NeedsUnlock { class },
                    };
                    assert_eq!(
                        got, want,
                        "prod={prod} unlock={unlock:?} class={class:?} settings={settings}"
                    );
                }
            }
        }
    }
}

#[test]
fn spot_checks_read_like_the_issue() {
    // A locked prod tab reads with `readonly` on either transport.
    assert_eq!(check_run(true, &Unlock::Locked, &READ, true), run(true));
    assert_eq!(check_run(true, &Unlock::Locked, &READ, false), run(true));
    // An INSERT on a locked prod tab over HTTP warns and would go read-only (the server refuses).
    assert_eq!(
        check_run(true, &Unlock::Locked, &DATA, true),
        RunVerdict::Warn {
            class: DATA,
            readonly: true
        }
    );
    // Over the Query API nothing can make it read-only: blocked until unlocked.
    assert_eq!(
        check_run(true, &Unlock::Locked, &DROP, false),
        RunVerdict::NeedsUnlock { class: DROP }
    );
    // Unknown is a write.
    assert_eq!(
        check_run(true, &UNLOCKED, &UNKNOWN, true),
        RunVerdict::Warn {
            class: UNKNOWN,
            readonly: false
        }
    );
    // Off prod nothing is read-only and only destructive statements ask.
    assert_eq!(check_run(false, &Unlock::Locked, &DDL, false), run(false));
}

#[test]
fn severity_orders_classes_and_max_keeps_the_worst() {
    let order = [READ, DATA, DDL, ADMIN, UNKNOWN, DROP];
    for w in order.windows(2) {
        assert!(w[0].severity() < w[1].severity(), "{w:?}");
    }
    assert_eq!(READ.max(DROP).max(DATA), DROP);
    assert_eq!(READ.max(READ), READ);
    assert_eq!(DATA.max(UNKNOWN), UNKNOWN);
    assert_eq!(DROP.label(), "DROP TABLE");
    assert!(DROP.is_destructive() && READ.is_read() && !UNKNOWN.is_read());
}

#[test]
fn frame_and_unlock_defaults() {
    assert_eq!(frame(true), Frame::Danger);
    assert_eq!(frame(false), Frame::Normal);
    assert_eq!(Unlock::default(), Unlock::Locked);
    assert!(UNLOCKED.is_unlocked() && !Unlock::Locked.is_unlocked());
}
