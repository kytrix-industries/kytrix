use std::fmt::Write;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ui_core::{
    math::{LogicalEdges, px},
    style::{FontSlant, VisualStyle},
    text::shaper::{TextSpan, TextStyle},
    tree::NodeId,
};

use crate::{
    kit::{
        context::{UiContext, col_g, col_w, ls, row_w},
        surface::Separator,
    },
    theme::{SurfaceRole, TextRole},
};

#[derive(Default)]
struct MdBuilder {
    containers: Vec<NodeId>,
    text_buf: String,
    spans: Vec<TextSpan>,
    in_code_block: bool,
    heading_level: Option<HeadingLevel>,
    list_ordered_next: Vec<Option<u64>>,
    pending_list_marker: bool,
    table_row: Option<NodeId>,
    table_is_head: bool,
    marks: [usize; 4],
}

impl MdBuilder {
    fn cur_parent(&self, root: NodeId) -> NodeId {
        *self.containers.last().unwrap_or(&root)
    }
    fn reset_inline(&mut self) {
        self.text_buf.clear();
        self.spans.clear();
        self.pending_list_marker = false;
    }
    fn flush(&mut self, ctx: &mut UiContext<'_>, parent: NodeId, is_head: bool) {
        self.pending_list_marker = false;
        if self.text_buf.is_empty() {
            return;
        }
        let p = ctx.theme.palette;
        let mut base = if let Some(lvl) = self.heading_level {
            let sz = match lvl {
                HeadingLevel::H1 => px(15.0),
                HeadingLevel::H2 => px(13.5),
                _ => px(12.5),
            };
            TextStyle::default()
                .with_size(sz)
                .with_weight(600)
                .with_color(p.text_primary)
        } else if is_head {
            ctx.theme.text_style(TextRole::Label, p.text_secondary)
        } else {
            ctx.theme.text_style(TextRole::Body, p.text_primary)
        };
        base.line_height = 1.4;
        let (text, spans) = (
            std::mem::take(&mut self.text_buf),
            std::mem::take(&mut self.spans),
        );
        ctx.mount_rich_text(parent, text.into(), spans, base, ls().width_percent(1.0));
    }
}

widget_struct! {
    pub struct MarkdownView<'a> { compact: bool = true }
    const new(source: &'a str => source: &'a str = source)
    setters { const compact: bool; }
}

impl MarkdownView<'_> {
    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let root = ctx.mount_box_plain(parent, col_w(if self.compact { 5.0 } else { 8.0 }));
        ctx.set_a11y(root, accesskit::Role::Document, "markdown", None);
        let mut md = MdBuilder {
            containers: vec![root],
            ..MdBuilder::default()
        };
        for ev in Parser::new_ext(
            self.source,
            Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
        ) {
            let cur = md.cur_parent(root);
            match ev {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        md.heading_level = Some(level);
                        md.reset_inline();
                    }
                    Tag::Paragraph if !md.pending_list_marker => md.reset_inline(),
                    Tag::BlockQuote(_) => {
                        let q = ctx.mount_box_plain(cur, row_w(8.0));
                        ctx.mount_box(
                            q,
                            ls().width(px(2.0)).height_percent(1.0),
                            VisualStyle::default().with_background(ctx.theme.palette.accent_border),
                        );
                        let inner = ctx.mount_box_plain(q, col_g(4.0).flex_grow(1.0));
                        md.containers.push(inner);
                    }
                    Tag::CodeBlock(_) => {
                        md.in_code_block = true;
                        md.reset_inline();
                    }
                    Tag::List(first) => {
                        md.flush(ctx, cur, false);
                        md.list_ordered_next.push(first);
                        let list = ctx.mount_box_plain(
                            cur,
                            col_w(3.0).padding(LogicalEdges::new(
                                px(10.0),
                                px(0.0),
                                px(0.0),
                                px(0.0),
                            )),
                        );
                        md.containers.push(list);
                    }
                    Tag::Item => {
                        md.reset_inline();
                        if let Some(Some(n)) = md.list_ordered_next.last_mut() {
                            let _ = write!(md.text_buf, "{n}. ");
                            *n += 1;
                        } else {
                            md.text_buf.push_str("• ");
                        }
                        md.pending_list_marker = true;
                    }
                    Tag::Table(_) => {
                        let tbl = ctx.mount_surface(
                            cur,
                            SurfaceRole::Content,
                            col_w(2.0).padding(LogicalEdges::all(px(4.0))),
                        );
                        md.containers.push(tbl);
                    }
                    Tag::TableHead | Tag::TableRow => {
                        md.table_is_head = matches!(tag, Tag::TableHead);
                        let py = px(if md.table_is_head { 4.0 } else { 3.0 });
                        md.table_row = Some(ctx.mount_box_plain(
                            cur,
                            row_w(8.0).padding(LogicalEdges::xy(px(6.0), py)),
                        ));
                    }
                    Tag::TableCell => md.reset_inline(),
                    Tag::Strong => md.marks[0] += 1,
                    Tag::Emphasis => md.marks[1] += 1,
                    Tag::Strikethrough => md.marks[2] += 1,
                    Tag::Link { .. } => md.marks[3] += 1,
                    _ => {}
                },
                Event::End(end) => match end {
                    TagEnd::Heading(_) => {
                        md.flush(ctx, cur, false);
                        md.heading_level = None;
                    }
                    TagEnd::Paragraph | TagEnd::Item => md.flush(ctx, cur, false),
                    TagEnd::BlockQuote(_) | TagEnd::Table => {
                        md.containers.pop();
                    }
                    TagEnd::CodeBlock => {
                        md.in_code_block = false;
                        let code_box = ctx.mount_surface(
                            cur,
                            SurfaceRole::Content,
                            col_w(0.0).padding(LogicalEdges::xy(px(8.0), px(6.0))),
                        );
                        let code = std::mem::take(&mut md.text_buf);
                        md.spans.clear();
                        ctx.mount_text(
                            code_box,
                            code.trim_end_matches('\n'),
                            TextRole::Code,
                            ctx.theme.palette.text_primary,
                            ls().width_percent(1.0),
                        );
                    }
                    TagEnd::List(_) => {
                        md.list_ordered_next.pop();
                        md.containers.pop();
                    }
                    TagEnd::TableHead => {
                        (md.table_row, md.table_is_head) = (None, false);
                        Separator::horizontal().mount(ctx, cur);
                    }
                    TagEnd::TableRow => md.table_row = None,
                    TagEnd::TableCell => {
                        let row = md.table_row.expect("table cell inside table row");
                        let cell = ctx.mount_box_plain(row, ls().row().flex_grow(1.0));
                        let is_head = md.table_is_head;
                        md.flush(ctx, cell, is_head);
                    }
                    TagEnd::Strong => md.marks[0] = md.marks[0].saturating_sub(1),
                    TagEnd::Emphasis => md.marks[1] = md.marks[1].saturating_sub(1),
                    TagEnd::Strikethrough => md.marks[2] = md.marks[2].saturating_sub(1),
                    TagEnd::Link => md.marks[3] = md.marks[3].saturating_sub(1),
                    _ => {}
                },
                Event::Text(t) => {
                    let start = md.text_buf.len();
                    md.text_buf.push_str(&t);
                    if !md.in_code_block && md.marks.iter().any(|&c| c > 0) {
                        let p = ctx.theme.palette;
                        md.spans.push(TextSpan {
                            start,
                            end: md.text_buf.len(),
                            color: (md.marks[3] > 0)
                                .then_some(p.info)
                                .or_else(|| (md.marks[2] > 0).then_some(p.text_muted)),
                            font_weight: (md.marks[0] > 0).then_some(600),
                            font_slant: (md.marks[1] > 0).then_some(FontSlant::Italic),
                            underline: (md.marks[3] > 0).then_some(true),
                        });
                    }
                }
                Event::Code(c) => {
                    let start = md.text_buf.len();
                    md.text_buf.push_str(&c);
                    md.spans.push(TextSpan {
                        start,
                        end: md.text_buf.len(),
                        color: Some(ctx.theme.palette.accent),
                        font_weight: Some(500),
                        font_slant: None,
                        underline: None,
                    });
                }
                Event::SoftBreak => md.text_buf.push(' '),
                Event::HardBreak => md.text_buf.push('\n'),
                Event::Rule => {
                    md.flush(ctx, cur, false);
                    Separator::horizontal().margin(px(3.0)).mount(ctx, cur);
                }
                _ => {}
            }
        }
        root
    }
}
