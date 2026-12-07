macro_rules! text_methods {
    () => {
        pub fn text_edit_undo(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::undo(self, window, node)
        }

        pub fn text_edit_redo(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::redo(self, window, node)
        }

        #[must_use]
        pub fn focused_editable(
            &self,
            window: crate::window::WindowId,
        ) -> Option<crate::node::id::NodeId> {
            crate::text_edit::focused_node(self, window)
        }

        #[must_use]
        pub fn text_edit_caret_visible(&self, window: crate::window::WindowId) -> Option<bool> {
            crate::text_edit::caret_visible(self, window)
        }

        #[must_use]
        pub fn font_stack(&self) -> &crate::text::FontStack {
            text_pass::font_stack(self)
        }

        #[must_use]
        pub fn font_stack_version(&self) -> u32 {
            text_pass::font_stack_version(self)
        }

        #[must_use]
        pub fn text_diagnostics(&self) -> &[crate::text::TextDiagnostic] {
            text_pass::text_diagnostics(self)
        }

        pub fn font_stack_status(&mut self) -> crate::text::FontStackStatus {
            text_pass::font_stack_status(self)
        }

        pub fn set_font_stack(&mut self, stack: crate::text::FontStack) -> u32 {
            text_pass::set_font_stack(self, stack)
        }

        pub fn reload_system_fonts(&mut self) -> u32 {
            text_pass::reload_system_fonts(self)
        }

        pub fn refresh_text(
            &mut self,
            window: crate::window::WindowId,
        ) -> Option<Result<crate::text::TextPassReport, crate::error::EngineError>> {
            text_pass::refresh_text(self, window)
        }

        pub fn layout_text(
            &mut self,
            window: crate::window::WindowId,
        ) -> Option<Result<crate::text::TextLayoutReport, crate::error::EngineError>> {
            text_pass::layout_text(self, window)
        }

        pub fn text_edit_value(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<smol_str::SmolStr, crate::error::EngineError> {
            crate::text_edit::value(self, window, node)
        }

        pub fn text_edit_set_value(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            text: &str,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_value(self, window, node, text)
        }

        pub fn text_edit_snapshot(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<crate::text_edit::TextEditSnapshot, crate::error::EngineError> {
            crate::text_edit::snapshot(self, window, node)
        }

        pub fn text_edit_composition(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<Option<crate::text_edit::TextEditComposition>, crate::error::EngineError> {
            crate::text_edit::composition(self, window, node)
        }

        pub fn text_edit_metrics(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<crate::text_edit::TextEditMetrics, crate::error::EngineError> {
            crate::text_edit::metrics(self, window, node)
        }

        pub fn text_edit_paragraphs_for_edit_after_edit(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            range: core::ops::Range<usize>,
            inserted: &str,
        ) -> Result<core::ops::Range<usize>, crate::error::EngineError> {
            crate::text_edit::paragraphs_for_edit_after_edit(self, window, node, range, inserted)
        }

        pub fn text_edit_paragraph_at_byte(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            byte: usize,
        ) -> Result<(usize, usize), crate::error::EngineError> {
            crate::text_edit::paragraph_at_byte(self, window, node, byte)
        }

        pub fn text_edit_paragraph_bytes(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            index: usize,
        ) -> Result<core::ops::Range<usize>, crate::error::EngineError> {
            crate::text_edit::paragraph_bytes(self, window, node, index)
        }

        pub fn text_edit_paragraphs_for_edit(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            range: core::ops::Range<usize>,
        ) -> Result<core::ops::Range<usize>, crate::error::EngineError> {
            crate::text_edit::paragraphs_for_edit(self, window, node, range)
        }

        pub fn text_edit_paragraph_global_byte(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            index: usize,
            local: usize,
        ) -> Result<usize, crate::error::EngineError> {
            crate::text_edit::paragraph_global_byte(self, window, node, index, local)
        }

        pub fn text_edit_set_placeholder(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            placeholder: &str,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_placeholder(self, window, node, placeholder)
        }

        pub fn text_edit_set_label(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            label: impl Into<smol_str::SmolStr>,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_label(self, window, node, label.into())
        }

        pub fn text_edit_placeholder_color(
            &self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
        ) -> Result<Option<crate::paint::color::Color>, crate::error::EngineError> {
            crate::text_edit::placeholder_color(self, window, node)
        }

        pub fn text_edit_set_a11y_invalid(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            invalid: bool,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_a11y_invalid(self, window, node, invalid)
        }

        pub fn text_edit_set_placeholder_color(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            color: crate::paint::color::Color,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_color(
                self,
                window,
                node,
                crate::text_edit::EditableColorSlot::Placeholder,
                color,
            )
        }

        pub fn text_edit_set_caret_color(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            color: crate::paint::color::Color,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_color(
                self,
                window,
                node,
                crate::text_edit::EditableColorSlot::Caret,
                color,
            )
        }

        pub fn text_edit_set_selection_color(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            color: crate::paint::color::Color,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_color(
                self,
                window,
                node,
                crate::text_edit::EditableColorSlot::Selection,
                color,
            )
        }

        pub fn text_edit_set_composition_color(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            color: crate::paint::color::Color,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_color(
                self,
                window,
                node,
                crate::text_edit::EditableColorSlot::Composition,
                color,
            )
        }

        pub fn text_edit_set_text_style(
            &mut self,
            window: crate::window::WindowId,
            node: crate::node::id::NodeId,
            style: crate::text::TextStylePatch,
        ) -> Result<bool, crate::error::EngineError> {
            crate::text_edit::set_text_style(self, window, node, style)
        }

        #[must_use]
        pub fn measure_text(
            &mut self,
            content: &crate::text::TextContent,
            max_width: Option<crate::math::LogicalPx>,
        ) -> crate::math::LogicalSize {
            canvas_text::measure_text(self, content, max_width)
        }
    };
}
pub(crate) use text_methods;
