use serde::{Deserialize, Serialize};

macro_rules! define_ids {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
            pub struct $name(pub u64);
        )+
    };
}

define_ids!(BufferId, PaneId, WindowId, SpaceId, PanelId);
