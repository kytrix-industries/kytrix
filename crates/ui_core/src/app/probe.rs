macro_rules! probe_methods {
    () => {
        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        #[must_use]
        pub fn frame_hook_invocations(&self) -> u64 {
            self.frame_hook_invocations
        }

        #[cfg(feature = "perf-probe")]
        #[must_use]
        pub fn runtime_diagnostics(
            &self,
            window: crate::window::WindowId,
        ) -> Option<crate::perf::diagnostics::RuntimeDiagnostics> {
            crate::perf::diagnostics::collect(self, window)
        }

        #[cfg(any(test, feature = "test-support", feature = "perf-probe"))]
        #[must_use]
        pub fn frame_sample_time(&self) -> std::time::Instant {
            self.frame_time
        }

        #[cfg(feature = "test-support")]
        pub fn note_frame_hook_trigger_for_test(&mut self, trigger: frame_hook::FrameHookTrigger) {
            self.note_frame_hook_trigger(trigger);
        }

        #[cfg(feature = "test-support")]
        pub fn run_frame_hook_for_test(&mut self) {
            self.run_frame_hook();
        }

        #[cfg(all(test, feature = "test-support"))]
        #[must_use]
        pub fn text_shape_count(&self) -> u32 {
            self.text_runtime.text.shape_count()
        }

        #[cfg(feature = "perf-probe")]
        pub fn set_a11y_capture_for_probe(&mut self, window: crate::window::WindowId, on: bool) {
            a11y::set_a11y_capture(self, window, on);
        }

        #[cfg(feature = "perf-probe")]
        pub fn run_frame_hook_for_probe(&mut self) {
            self.run_frame_hook();
        }

        #[cfg(feature = "perf-probe")]
        pub fn force_atlas_rebuild(&mut self, kind: crate::paint::atlas::AtlasKind) -> bool {
            self.text_runtime.glyph_atlas.force_rebuild(kind)
        }

        #[cfg(feature = "perf-probe")]
        #[must_use]
        pub fn atlas_epoch(&self) -> u32 {
            self.text_runtime.glyph_atlas.atlas_epoch()
        }

        #[cfg(feature = "perf-probe")]
        #[must_use]
        pub fn color_atlas_epoch(&self) -> u32 {
            self.text_runtime.glyph_atlas.color_atlas_epoch()
        }

        #[cfg(feature = "perf-probe")]
        #[must_use]
        pub fn atlas_page_count(&self) -> u16 {
            self.text_runtime.glyph_atlas.page_count()
        }

        #[cfg(feature = "perf-probe")]
        #[must_use]
        pub fn text_pending_for_probe(&self) -> (usize, usize) {
            let mut pending = 0usize;
            let mut total = 0usize;
            for window in self.window_set.windows.values() {
                let tree = window.tree();
                for node in tree.text_nodes() {
                    total += 1;
                    if tree
                        .text_slot(*node)
                        .is_some_and(|slot| slot.raster_pending())
                    {
                        pending += 1;
                    }
                }
            }
            (pending, total)
        }

        #[cfg(feature = "test-support")]
        #[must_use]
        pub fn signal_write_calls(&self) -> u64 {
            self.signal_write_calls
        }

        #[cfg(any(test, feature = "test-support"))]
        #[must_use]
        pub fn node_handler_registered(&self, action: &crate::event::Action) -> bool {
            self.has_registered_handler(action)
        }

        #[cfg(any(test, feature = "test-support"))]
        #[must_use]
        pub fn action_target_node(
            &self,
            window: crate::window::WindowId,
            action: &crate::event::Action,
        ) -> Option<crate::node::id::NodeId> {
            let target = self.window(window)?;
            let tree = target.tree();
            let mut found = None;
            tree.for_each_dfs(|node| {
                if found.is_none()
                    && tree
                        .interaction(node)
                        .is_some_and(|interaction| interaction.action.as_ref() == Some(action))
                {
                    found = Some(node);
                }
            });
            found
        }

        #[cfg(feature = "test-support")]
        #[must_use]
        pub fn scoped_key_binding_count(
            &self,
            window: crate::window::WindowId,
            scope: crate::node::id::NodeId,
        ) -> usize {
            style_pass::scoped_binding_count(self, window, scope)
        }

        #[cfg(feature = "perf-probe")]
        #[must_use]
        pub fn a11y_snapshot_for_probe(
            &mut self,
            window: crate::window::WindowId,
        ) -> Option<crate::a11y::A11yTreeSnapshot> {
            self.a11y_take(window)
        }

        #[cfg(any(test, feature = "perf-probe"))]
        pub fn evict_glyph_atlas_page_for_probe(
            &mut self,
            kind: crate::paint::atlas::AtlasKind,
            page: u16,
        ) -> bool {
            self.text_runtime.glyph_atlas.evict_page(kind, page)
        }

        #[cfg(any(test, feature = "perf-probe"))]
        #[must_use]
        pub fn glyph_atlas_page_epoch_for_probe(
            &self,
            kind: crate::paint::atlas::AtlasKind,
            page: u16,
        ) -> Option<u32> {
            self.text_runtime.glyph_atlas.page_epoch_of(kind, page)
        }

        #[cfg(any(test, feature = "test-support"))]
        pub fn register_window_action(
            &mut self,
            window: crate::window::WindowId,
            action: crate::event::Action,
            handler: impl FnMut(&mut crate::interaction::ActionCtx<'_>) + 'static,
        ) -> bool {
            let Some(target) = self.window(window) else {
                return false;
            };
            let root = target.tree().root();
            self.set_action_handler(window, root, action, handler)
                .is_ok()
        }

        #[cfg(feature = "test-support")]
        #[must_use]
        pub fn focus_diagnostics(
            &self,
            window: crate::window::WindowId,
        ) -> Vec<crate::focus::diagnostics::FocusDiagnostic> {
            self.window_set
                .windows
                .get(&window)
                .map_or_else(Vec::new, crate::focus::diagnostics::collect)
        }

        #[cfg(feature = "test-support")]
        pub fn dispatch_input_tracked_for_test(
            &mut self,
            window: crate::window::WindowId,
            event: crate::event::InputEvent,
        ) -> (crate::event::InputOutcome, bool) {
            input::dispatch_input_tracked(self, window, event)
        }
    };
}
pub(crate) use probe_methods;
