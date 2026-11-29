//! Desktop Pet engine: universal `.opanim` archive loader, state machine,
//! trait-based unique behaviors, and procedural test pet pack generator.

pub mod behavior;
pub mod blueprint;
pub mod generator;
pub mod pack;
pub mod runtime;
pub mod traits;

#[allow(unused_imports)]
pub use behavior::{
    BehaviorAction, BehaviorBinding, BehaviorCondition, BehaviorNode, BehaviorTarget,
    ClickReaction, PetEnvInput, PetEventsConfig,
};
#[allow(unused_imports)]
pub use blueprint::{BlueprintLink, BlueprintNode, BlueprintNodeKind, PetBlueprintGraph};
#[allow(unused_imports)]
pub use pack::{PetBehaviorConfig, PetDefaultsConfig, PetManifest, PetPack, PetPreviewMeta, PetStateEntry};
pub use runtime::PetRuntime;
#[allow(unused_imports)]
pub use traits::{
    build_effect, PetEffect, PetEffectContext, PetStateKind, PetVisualDelta, UniqueEffectSpec,
};
