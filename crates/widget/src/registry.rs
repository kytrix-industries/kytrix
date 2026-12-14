use ahash::AHashMap;
use smol_str::SmolStr;
use thiserror::Error;
use ui::tree::NodeId;

use crate::{
    contract::{ErasedWidget, Widget, WidgetAdapter, WidgetContext, WidgetInit},
    descriptor::{WidgetCategory, WidgetDescriptor},
    identity::WidgetId,
    persistence::{PaneContentSpec, decode_or_default},
    warm_cache::WarmPayload,
};

pub(crate) struct MountPayload {
    pub header_slot: NodeId,
    pub body_slot: NodeId,
    pub content: PaneContentSpec,
    pub pane_warm: Option<WarmPayload>,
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
            factory: mount_widget::<W>,
        }
    }

    pub const fn descriptor(&self) -> &WidgetDescriptor {
        &self.descriptor
    }

    pub fn default_content(&self) -> PaneContentSpec {
        PaneContentSpec::Widget {
            widget_id: SmolStr::new(self.descriptor.id.as_str()),
            config: None,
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

fn mount_widget<W: Widget>(
    payload: MountPayload,
    ctx: &mut WidgetContext<'_>,
) -> Box<dyn ErasedWidget> {
    let raw_cfg = match payload.content {
        PaneContentSpec::Widget { config, .. } => config,
        PaneContentSpec::Empty => None,
    };
    let config = decode_or_default::<W::Config>(raw_cfg);
    let warm = payload
        .pane_warm
        .and_then(|p| p.downcast::<W::Warm>().ok().map(|b| *b));
    let widget = W::mount(
        WidgetInit {
            header_slot: payload.header_slot,
            body_slot: payload.body_slot,
            config,
            warm,
        },
        ctx,
    );
    Box::new(WidgetAdapter::new(widget))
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
