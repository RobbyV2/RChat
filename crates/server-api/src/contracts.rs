//! Examples the type system must reject.

/// ```compile_fail
/// use std::time::Duration;
///
/// use rchat_server_api::{After, MessageDto, Point};
///
/// pub struct Pinned1;
///
/// impl Point for Pinned1 {
///     const ID: &'static str = "message.pinned";
///     const MAJOR: u32 = 1;
///     const DEADLINE: Duration = Duration::from_millis(500);
///     type Input = MessageDto;
///     type Output = MessageDto;
/// }
///
/// impl After for Pinned1 {}
/// ```
pub fn after_without_identity() {}

/// ```compile_fail
/// use rchat_server_api::points::message;
/// use rchat_server_api::prelude::*;
///
/// pub struct Forger;
///
/// impl Plugin for Forger {
///     fn about(&self) -> About {
///         About::feature("Forger", "Answers with a message of its own.")
///     }
///
///     fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
///         r.around::<message::Create1, _, _>(|_c, d, next| async move {
///             let stored = next.run(d).await?;
///             Ok(Answer::own(stored.get().clone()))
///         });
///         Ok(())
///     }
/// }
/// ```
pub fn around_answers_itself() {}

/// ```compile_fail
/// use rchat_server_api::points::message;
/// use rchat_server_api::prelude::*;
///
/// pub struct Old;
///
/// impl Plugin for Old {
///     fn about(&self) -> About {
///         About::feature("Old", "Uses a removed point.")
///     }
///
///     fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
///         r.before::<message::Send1, _, _>(|_c, d: MessageDraft| async move { Step::Go(d) });
///         Ok(())
///     }
/// }
/// ```
pub fn removed_point() {}

#[cfg(not(feature = "unstable"))]
/// ```compile_fail
/// use rchat_server_api::points::raw::HttpOp0;
/// use rchat_server_api::prelude::*;
///
/// pub struct Raw;
///
/// impl Plugin for Raw {
///     fn about(&self) -> About {
///         About::feature("Raw", "Uses an unstable point.")
///     }
///
///     fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
///         r.before::<HttpOp0, _, _>(|_c, body: String| async move { Step::Go(body) });
///         Ok(())
///     }
/// }
/// ```
pub fn undeclared_unstable() {}

/// ```compile_fail
/// use rchat_server_api::points::perms;
/// use rchat_server_api::prelude::*;
///
/// pub struct Wider;
///
/// impl Plugin for Wider {
///     fn about(&self) -> About {
///         About::feature("Wider", "Adds a bit that isn't safe.")
///     }
///
///     fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
///         r.after::<perms::Effective1, _, _>(|_c, mut p| async move {
///             p.add(SafeBit::Ban);
///             p
///         });
///         Ok(())
///     }
/// }
/// ```
pub fn unsafe_bit() {}

/// ```compile_fail
/// use rchat_server_api::points::reaction;
/// use rchat_server_api::prelude::*;
///
/// pub struct Wrong;
///
/// impl Plugin for Wrong {
///     fn about(&self) -> About {
///         About::feature("Wrong", "Uses a kind a point doesn't take.")
///     }
///
///     fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
///         r.before::<reaction::Add1, _, _>(|_c, m: MessageDto| async move { Step::Go(m) });
///         Ok(())
///     }
/// }
/// ```
pub fn wrong_kind() {}

/// ```compile_fail
/// use rchat_server_api::{Before, Point, Registrar, Step};
/// struct Impostor;
/// impl Point for Impostor {
///     const ID: &'static str = "message.create";
///     const MAJOR: u32 = 1;
///     const DEADLINE: std::time::Duration = std::time::Duration::from_secs(1);
///     type Input = String;
///     type Output = String;
/// }
/// impl Before for Impostor {}
/// fn register(r: &mut Registrar) {
///     r.before::<Impostor, _, _>(|_, body| async move { Step::Go(body) });
/// }
/// ```
pub fn duplicate_marker() {}
