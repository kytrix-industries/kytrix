use std::{cell::RefCell, rc::Rc};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use smol_str::SmolStr;
use ui_core::{
    math::{LogicalEdges, px},
    style::{Cursor, FontSlant, LayoutStyle, VisualStyle},
    text::{TextContent, TextSpan, TextStyle},
    tree::NodeId,
};

use crate::{
    kit::{Separator, UiContext, wire_click_handler},
    theme::{SurfaceRole, TextRole},
};

type LinkClickCallback = Rc<RefCell<dyn FnMut(SmolStr)>>;

pub struct MarkdownView<'a> {
    pub source: &'a str,
    pub compact: bool,
}

impl<'a> MarkdownView<'a> {
    pub const fn new(source: &'a str) -> Self {
        Self {
            source,
            compact: true,
        }
    }

    pub const fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        self.mount_inner(ctx, parent, None)
    }

    pub fn mount_with_links(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_link_click: impl FnMut(SmolStr) + 'static,
    ) -> NodeId {
        self.mount_inner(ctx, parent, Some(Rc::new(RefCell::new(on_link_click))))
    }

    fn mount_inner(
        &self,
        ctx: &mut UiContext<'_>,
        parent: NodeId,
        on_link_click: Option<LinkClickCallback>,
    ) -> NodeId {
        let gap = if self.compact { px(5.0) } else { px(8.0) };
        let root = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), gap),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            root,
            accesskit::Role::Document,
            SmolStr::new_static("markdown"),
            None,
        );

        let mut opts = Options::empty();
        opts.insert(Options::ENABLE_STRIKETHROUGH);
        opts.insert(Options::ENABLE_TABLES);

        let parser = Parser::new_ext(self.source, opts);
        let mut container_stack: Vec<NodeId> = vec![root];
        let mut text_buf = String::new();
        let mut spans: Vec<TextSpan> = Vec::new();
        let mut in_code_block = false;
        let mut heading_level: Option<HeadingLevel> = None;
        let mut list_ordered_next: Vec<Option<u64>> = Vec::new();
        let mut table_row_node: Option<NodeId> = None;
        let mut table_is_head = false;

        let mut bold_depth = 0usize;
        let mut italic_depth = 0usize;
        let mut strike_depth = 0usize;
        let mut link_depth = 0usize;
        let mut active_link_url: Option<SmolStr> = None;
        let mut paragraph_link_url: Option<SmolStr> = None;

        let flush_paragraph = |ctx: &mut UiContext<'_>,
                               parent_node: NodeId,
                               buf: &mut String,
                               spans: &mut Vec<TextSpan>,
                               heading: Option<HeadingLevel>,
                               is_table_head: bool,
                               link_url: &mut Option<SmolStr>,
                               link_cb: &Option<LinkClickCallback>| {
            let captured_url = link_url.take();
            if buf.is_empty() {
                return;
            }
            let mut base = if let Some(lvl) = heading {
                let sz = match lvl {
                    HeadingLevel::H1 => px(15.0),
                    HeadingLevel::H2 => px(13.5),
                    _ => px(12.5),
                };
                TextStyle::default()
                    .with_size(sz)
                    .with_weight(600)
                    .with_color(ctx.theme.palette.text_primary)
            } else if is_table_head {
                ctx.theme
                    .text_style(TextRole::Label, ctx.theme.palette.text_secondary)
            } else {
                ctx.theme
                    .text_style(TextRole::Body, ctx.theme.palette.text_primary)
            };
            base.line_height = 1.4;
            let content_text = std::mem::take(buf);
            let content_spans = std::mem::take(spans);
            let node = ctx
                .window
                .tree
                .create_node(
                    parent_node,
                    ui_core::tree::NodeKind::Text(UiContext::alloc_text_id()),
                    std::sync::Arc::new(LayoutStyle::default().width_percent(1.0)),
                    VisualStyle::default_arc(),
                )
                .expect("markdown text node");
            ctx.window.texts.set(
                node,
                TextContent {
                    text: content_text.into(),
                    spans: content_spans,
                    style_override: Some(base),
                    version: 1,
                },
            );
            if let (Some(url), Some(cb)) = (captured_url, link_cb) {
                ctx.set_cursor(node, Cursor::Pointer);
                let cb_clone = Rc::clone(cb);
                wire_click_handler(ctx, node, false, move || {
                    (cb_clone.borrow_mut())(url.clone());
                });
            }
            ctx.window.mark_scene_dirty();
        };

        for ev in parser {
            let cur_parent = *container_stack.last().unwrap_or(&root);
            match ev {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        heading_level = Some(level);
                        text_buf.clear();
                        spans.clear();
                        paragraph_link_url = None;
                    }
                    Tag::Paragraph => {
                        text_buf.clear();
                        spans.clear();
                        paragraph_link_url = None;
                    }
                    Tag::BlockQuote(_) => {
                        let q = ctx.mount_box(
                            cur_parent,
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .gap(px(8.0), px(0.0)),
                            VisualStyle::default(),
                        );
                        ctx.mount_box(
                            q,
                            LayoutStyle::default().width(px(2.0)).height_percent(1.0),
                            VisualStyle::default().with_background(ctx.theme.palette.accent_border),
                        );
                        let inner = ctx.mount_box(
                            q,
                            LayoutStyle::default()
                                .column()
                                .flex_grow(1.0)
                                .gap(px(0.0), px(4.0)),
                            VisualStyle::default(),
                        );
                        container_stack.push(inner);
                    }
                    Tag::CodeBlock(_) => {
                        in_code_block = true;
                        text_buf.clear();
                        spans.clear();
                    }
                    Tag::List(first_num) => {
                        list_ordered_next.push(first_num);
                        let list = ctx.mount_box(
                            cur_parent,
                            LayoutStyle::default()
                                .column()
                                .width_percent(1.0)
                                .padding(LogicalEdges::new(px(10.0), px(0.0), px(0.0), px(0.0)))
                                .gap(px(0.0), px(3.0)),
                            VisualStyle::default(),
                        );
                        container_stack.push(list);
                    }
                    Tag::Item => {
                        let marker = match list_ordered_next.last_mut() {
                            Some(Some(n)) => {
                                let s = format!("{n}. ");
                                *n += 1;
                                s
                            }
                            _ => "• ".to_owned(),
                        };
                        text_buf.clear();
                        spans.clear();
                        paragraph_link_url = None;
                        text_buf.push_str(&marker);
                    }
                    Tag::Table(_) => {
                        let tbl = ctx.mount_surface(
                            cur_parent,
                            SurfaceRole::Sunken,
                            LayoutStyle::default()
                                .column()
                                .width_percent(1.0)
                                .padding(LogicalEdges::all(px(4.0)))
                                .gap(px(0.0), px(2.0)),
                        );
                        container_stack.push(tbl);
                    }
                    Tag::TableHead => {
                        table_is_head = true;
                        let row = ctx.mount_box(
                            cur_parent,
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .padding(LogicalEdges::xy(px(6.0), px(4.0)))
                                .gap(px(8.0), px(0.0)),
                            VisualStyle::default(),
                        );
                        table_row_node = Some(row);
                    }
                    Tag::TableRow => {
                        table_is_head = false;
                        let row = ctx.mount_box(
                            cur_parent,
                            LayoutStyle::default()
                                .row()
                                .width_percent(1.0)
                                .padding(LogicalEdges::xy(px(6.0), px(3.0)))
                                .gap(px(8.0), px(0.0)),
                            VisualStyle::default(),
                        );
                        table_row_node = Some(row);
                    }
                    Tag::TableCell => {
                        text_buf.clear();
                        spans.clear();
                        paragraph_link_url = None;
                    }
                    Tag::Strong => bold_depth += 1,
                    Tag::Emphasis => italic_depth += 1,
                    Tag::Strikethrough => strike_depth += 1,
                    Tag::Link { dest_url, .. } => {
                        link_depth += 1;
                        let url = SmolStr::from(dest_url.as_ref());
                        active_link_url = Some(url.clone());
                        if paragraph_link_url.is_none() {
                            paragraph_link_url = Some(url);
                        }
                    }
                    _ => {}
                },
                Event::End(tag_end) => match tag_end {
                    TagEnd::Heading(_) => {
                        flush_paragraph(
                            ctx,
                            cur_parent,
                            &mut text_buf,
                            &mut spans,
                            heading_level,
                            false,
                            &mut paragraph_link_url,
                            &on_link_click,
                        );
                        heading_level = None;
                    }
                    TagEnd::Paragraph | TagEnd::Item => {
                        flush_paragraph(
                            ctx,
                            cur_parent,
                            &mut text_buf,
                            &mut spans,
                            None,
                            false,
                            &mut paragraph_link_url,
                            &on_link_click,
                        );
                    }
                    TagEnd::BlockQuote(_) => {
                        if container_stack.len() > 1 {
                            container_stack.pop();
                        }
                    }
                    TagEnd::CodeBlock => {
                        in_code_block = false;
                        let code_box = ctx.mount_surface(
                            cur_parent,
                            SurfaceRole::Sunken,
                            LayoutStyle::default()
                                .column()
                                .width_percent(1.0)
                                .padding(LogicalEdges::xy(px(8.0), px(6.0))),
                        );
                        let code_text = std::mem::take(&mut text_buf);
                        spans.clear();
                        ctx.mount_text(
                            code_box,
                            code_text.trim_end_matches('\n'),
                            TextRole::Code,
                            ctx.theme.palette.text_primary,
                            LayoutStyle::default().width_percent(1.0),
                        );
                    }
                    TagEnd::List(_) => {
                        list_ordered_next.pop();
                        if container_stack.len() > 1 {
                            container_stack.pop();
                        }
                    }
                    TagEnd::Table => {
                        if container_stack.len() > 1 {
                            container_stack.pop();
                        }
                    }
                    TagEnd::TableHead => {
                        table_row_node = None;
                        table_is_head = false;
                        Separator::horizontal().mount(ctx, cur_parent);
                    }
                    TagEnd::TableRow => {
                        table_row_node = None;
                    }
                    TagEnd::TableCell => {
                        if let Some(row) = table_row_node {
                            let cell = ctx.mount_box(
                                row,
                                LayoutStyle::default().row().flex_grow(1.0),
                                VisualStyle::default(),
                            );
                            flush_paragraph(
                                ctx,
                                cell,
                                &mut text_buf,
                                &mut spans,
                                None,
                                table_is_head,
                                &mut paragraph_link_url,
                                &on_link_click,
                            );
                        }
                    }
                    TagEnd::Strong => bold_depth = bold_depth.saturating_sub(1),
                    TagEnd::Emphasis => italic_depth = italic_depth.saturating_sub(1),
                    TagEnd::Strikethrough => strike_depth = strike_depth.saturating_sub(1),
                    TagEnd::Link => {
                        link_depth = link_depth.saturating_sub(1);
                        if link_depth == 0 {
                            active_link_url = None;
                        }
                    }
                    _ => {}
                },
                Event::Text(t) => {
                    let start = text_buf.len();
                    text_buf.push_str(&t);
                    let end = text_buf.len();
                    if !in_code_block
                        && (bold_depth > 0
                            || italic_depth > 0
                            || strike_depth > 0
                            || link_depth > 0)
                    {
                        spans.push(TextSpan {
                            start,
                            end,
                            color: (link_depth > 0).then_some(ctx.theme.palette.info).or_else(
                                || (strike_depth > 0).then_some(ctx.theme.palette.text_muted),
                            ),
                            font_weight: (bold_depth > 0).then_some(600),
                            font_slant: (italic_depth > 0).then_some(FontSlant::Italic),
                            underline: (link_depth > 0).then_some(true),
                        });
                    }
                }
                Event::Code(c) => {
                    let start = text_buf.len();
                    text_buf.push_str(&c);
                    let end = text_buf.len();
                    spans.push(TextSpan {
                        start,
                        end,
                        color: Some(ctx.theme.palette.accent),
                        font_weight: Some(500),
                        font_slant: None,
                        underline: None,
                    });
                }
                Event::SoftBreak => text_buf.push(' '),
                Event::HardBreak => text_buf.push('\n'),
                Event::Rule => {
                    flush_paragraph(
                        ctx,
                        cur_parent,
                        &mut text_buf,
                        &mut spans,
                        None,
                        false,
                        &mut paragraph_link_url,
                        &on_link_click,
                    );
                    Separator::horizontal()
                        .margin(px(3.0))
                        .mount(ctx, cur_parent);
                }
                _ => {}
            }
        }

        let _ = active_link_url;
        if !text_buf.is_empty() {
            let cur_parent = *container_stack.last().unwrap_or(&root);
            flush_paragraph(
                ctx,
                cur_parent,
                &mut text_buf,
                &mut spans,
                heading_level,
                false,
                &mut paragraph_link_url,
                &on_link_click,
            );
        }

        root
    }
}
