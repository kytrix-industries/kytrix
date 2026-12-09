use ahash::AHashMap;
use app_config::{
    widget::decode_or_default,
    workspace::{InstrumentTabSpec, PaneContentSpec},
};
use smol_str::SmolStr;
use thiserror::Error;
use ui_core::tree::NodeId;

use crate::{
    contract::{
        ErasedWidget, InstrumentTabWidget, PlainWidgetAdapter, TabbedInstrumentHost, Widget,
        WidgetContext, WidgetInit,
    },
    descriptor::{WidgetCategory, WidgetDescriptor},
    follow::FollowMissingTabPolicy,
    identity::{TabId, WidgetId},
    warm_cache::WarmPayload,
};

pub(crate) struct MountPayload {
    pub body_slot: NodeId,
    pub toolbar_slot: NodeId,
    pub content: PaneContentSpec,
    pub pane_warm: Option<WarmPayload>,
    pub tab_warm: AHashMap<TabId, WarmPayload>,
    pub missing_policy: FollowMissingTabPolicy,
}

type FactoryFn = fn(MountPayload, &mut WidgetContext<'_>) -> Box<dyn ErasedWidget>;

#[derive(Clone)]
pub struct WidgetRegistration {
    descriptor: WidgetDescriptor,
    factory: FactoryFn,
}

impl WidgetRegistration {
    pub fn for_widget<W: Widget>() -> Self {
        Self {
            descriptor: W::DESCRIPTOR,
            factory: mount_plain::<W>,
        }
    }

    pub fn for_tabbed<W: InstrumentTabWidget>() -> Self {
        Self {
            descriptor: W::DESCRIPTOR,
            factory: mount_tabbed::<W>,
        }
    }

    pub const fn descriptor(&self) -> &WidgetDescriptor {
        &self.descriptor
    }

    pub fn default_content(&self) -> PaneContentSpec {
        if self.descriptor.instrument_role.supports_tabs() {
            PaneContentSpec::TabbedWidget {
                widget_id: SmolStr::new(self.descriptor.id.as_str()),
                tabs: vec![InstrumentTabSpec::empty()],
                active_tab: 0,
            }
        } else {
            PaneContentSpec::Widget {
                widget_id: SmolStr::new(self.descriptor.id.as_str()),
                config: None,
            }
        }
    }

    pub(crate) fn mount(
        &self,
        payload: MountPayload,
        ctx: &mut WidgetContext<'_>,
    ) -> Box<dyn ErasedWidget> {
        (self.factory)(payload, ctx)
    }
}

fn mount_plain<W: Widget>(
    payload: MountPayload,
    ctx: &mut WidgetContext<'_>,
) -> Box<dyn ErasedWidget> {
    let raw_cfg = match payload.content {
        PaneContentSpec::Widget { config, .. } => config,
        _ => None,
    };
    let config = decode_or_default::<W::Config>(raw_cfg);
    let warm = payload
        .pane_warm
        .and_then(|p| p.downcast::<W::Warm>().ok().map(|b| *b));
    let widget = W::mount(
        WidgetInit {
            body_slot: payload.body_slot,
            toolbar_slot: payload.toolbar_slot,
            config,
            warm,
        },
        ctx,
    );
    Box::new(PlainWidgetAdapter::new(widget))
}

fn mount_tabbed<W: InstrumentTabWidget>(
    payload: MountPayload,
    ctx: &mut WidgetContext<'_>,
) -> Box<dyn ErasedWidget> {
    let (tabs, active_tab) = match payload.content {
        PaneContentSpec::TabbedWidget {
            tabs, active_tab, ..
        } => (tabs, active_tab),
        PaneContentSpec::Widget { config, .. } => (
            vec![InstrumentTabSpec {
                id: TabId::generate(),
                selection: None,
                pinned: true,
                config,
            }],
            0,
        ),
        PaneContentSpec::Empty => (vec![InstrumentTabSpec::empty()], 0),
    };
    let host = TabbedInstrumentHost::<W>::mount(
        payload.body_slot,
        payload.toolbar_slot,
        tabs,
        active_tab,
        payload.tab_warm,
        payload.missing_policy,
        ctx,
    );
    Box::new(host)
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum WidgetRegistryError {
    #[error("widget id `{0}` is already registered")]
    DuplicateId(WidgetId),
}

#[derive(Default)]
pub struct WidgetRegistry {
    entries: Vec<WidgetRegistration>,
    index: AHashMap<WidgetId, usize>,
}

impl WidgetRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        registration: WidgetRegistration,
    ) -> Result<(), WidgetRegistryError> {
        let id = registration.descriptor.id.clone();
        if self.index.contains_key(&id) {
            return Err(WidgetRegistryError::DuplicateId(id));
        }
        let pos = self.entries.len();
        self.entries.push(registration);
        self.index.insert(id, pos);
        Ok(())
    }

    pub fn register_widget<W: Widget>(&mut self) -> Result<(), WidgetRegistryError> {
        self.register(WidgetRegistration::for_widget::<W>())
    }

    pub fn register_tabbed<W: InstrumentTabWidget>(&mut self) -> Result<(), WidgetRegistryError> {
        self.register(WidgetRegistration::for_tabbed::<W>())
    }

    pub fn get(&self, id: &WidgetId) -> Option<&WidgetRegistration> {
        let &idx = self.index.get(id)?;
        self.entries.get(idx)
    }

    pub fn get_by_str(&self, id: &str) -> Option<&WidgetRegistration> {
        let parsed = WidgetId::parse(id).ok()?;
        self.get(&parsed)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &WidgetRegistration> {
        self.entries.iter()
    }

    pub fn by_category(&self, category: WidgetCategory) -> Vec<&WidgetDescriptor> {
        self.entries
            .iter()
            .filter(|r| r.descriptor.category == category)
            .map(|r| &r.descriptor)
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
