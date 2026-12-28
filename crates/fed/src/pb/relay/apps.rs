//! Preflight repeated app inputs before prost allocates vectors. Singular
//! parent fields also have a count limit to prevent merging split batches.
use super::*;

macro_rules! bounded {
    ($name:ident, $($tag:literal => $max:literal $(, $child:ident)?);+ $(;)?) => {
        impl Ranged for $name {
            const REPEATED: &'static [(u32, usize)] = &[$(($tag, $max)),+];

            fn check_child(tag: u32, body: &[u8]) -> Result<(), Malformed> {
                match tag {
                    $($($tag => check_counts::<$child>(body),)?)+
                    _ => Ok(()),
                }
            }

            fn in_range(&self) -> bool {
                true
            }
        }
    };
}

bounded!(AppCall, 7 => 1, AppWrites; 8 => 1, AppRun; 9 => 1, AppSignal; 11 => 1, AppDocEdit);
bounded!(AppWrites, 1 => 500, AppWrite);
bounded!(AppWrite, 1 => 1, AppCreate; 2 => 1, AppUpdate; 3 => 1);
bounded!(AppCreate, 2 => 1, AppValue);
bounded!(AppUpdate, 3 => 1, AppValue);
bounded!(AppRun, 2 => 1, AppValue);
bounded!(AppSignal, 2 => 1, AppValue);
bounded!(AppDocEdit, 4 => 1, AppValue);
bounded!(AppResult,
    3 => 1, AppDescription; 4 => 1, AppRecords; 5 => 1, AppWritten; 6 => 1, AppActionResult;
    8 => 1, AppDocument; 9 => 1, AppDocument; 10 => 1, AppSignals);
bounded!(AppRecords, 1 => 200, AppRecord);
bounded!(AppWritten, 1 => 500; 2 => 500, AppRecord);
bounded!(AppRecord, 7 => 1, AppValue);
bounded!(AppActionResult, 1 => 1, AppValue);
bounded!(AppDocument, 2 => 1, AppValue);
bounded!(AppSignals, 1 => 100, AppSignalEvent);
bounded!(AppSignalEvent, 4 => 1, AppValue);
bounded!(AppLinkStatement, 8 => 1, AppLinkDescription; 9 => 1, AppLinkDescription);
bounded!(AppLinkDescription, 3 => 8, AppLinkRoute; 4 => 8, AppLinkRoute);
bounded!(AppLinkTransfer, 12 => 1, AppValue);

impl Ranged for AppDescription {
    const REPEATED: &'static [(u32, usize)] = &[(4, 32)];

    fn in_range(&self) -> bool {
        self.roles.len() <= 32
    }
}

impl Ranged for AppLinkRoute {
    const REPEATED: &'static [(u32, usize)] = &[(2, 32)];

    fn in_range(&self) -> bool {
        self.fields.len() <= 32
    }
}

impl Ranged for AppValue {
    const REPEATED: &'static [(u32, usize)] = &[(1, 1)];

    fn check_child(_: u32, body: &[u8]) -> Result<(), Malformed> {
        api::check_wire(body).then_some(()).ok_or(Malformed::Decode)
    }

    fn in_range(&self) -> bool {
        self.document.is_some()
    }
}
