//! The Help tab: the pages of [`crate::help_doc`] drawn with egui. A contents
//! list on the left, the page on the right. Text, lists, tables and
//! pictures only; nothing here touches the disk or waits on a thread (the
//! pictures are decoded by the I/O worker and arrive as events).

use crate::app::{App, HelpImage};
use crate::help_doc::{Block, Span};
use egui::{Color32, RichText};

/// Pages are drawn at most this wide, so that lines stay readable on a wide
/// window.
const MAX_TEXT_WIDTH: f32 = 860.0;

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    make_textures(app, ui.ctx());
    let mut goto: Option<String> = None;
    egui::Panel::left("help_contents")
        .resizable(true)
        .default_size(230.0)
        .min_size(160.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(RichText::new("Contents").strong());
                for (i, p) in app.help.pages.iter().enumerate() {
                    if ui.selectable_label(app.help.page == i, p.title).clicked() {
                        goto = Some(p.id.to_owned());
                    }
                }
                if let Some(back) = app.help.came_from {
                    ui.separator();
                    ui.label(RichText::new(format!("F1 returns to the {back:?} tab")).weak());
                }
            });
        });
    egui::CentralPanel::default().show(ui, |ui| {
        let Some(page) = app.help.pages.get(app.help.page) else {
            ui.label("There are no Help pages.");
            return;
        };
        egui::ScrollArea::vertical()
            .id_salt(("help_page", page.id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(MAX_TEXT_WIDTH.min(ui.available_width()));
                for (n, b) in page.blocks.iter().enumerate() {
                    block(ui, b, (page.id, n), &app.help.images, &mut goto);
                }
                ui.add_space(24.0);
            });
    });
    if let Some(id) = goto {
        app.open_help(&id);
    }
}

/// Turns pictures decoded by the I/O worker into textures, one per frame.
fn make_textures(app: &mut App, ctx: &egui::Context) {
    let name = app.help.images.iter().find_map(|(n, i)| match i {
        HelpImage::Decoded(_) => Some(n.clone()),
        _ => None,
    });
    let Some(name) = name else { return };
    if let Some(HelpImage::Decoded(img)) = app.help.images.remove(&name) {
        let tex = ctx.load_texture(format!("help-{name}"), img, egui::TextureOptions::LINEAR);
        app.help.images.insert(name, HelpImage::Ready(tex));
        // More may be waiting.
        ctx.request_repaint();
    }
}

fn block(
    ui: &mut egui::Ui,
    b: &Block,
    key: (&str, usize),
    images: &std::collections::HashMap<String, HelpImage>,
    goto: &mut Option<String>,
) {
    match b {
        Block::Heading { level, text } => {
            ui.add_space(if *level == 1 { 2.0 } else { 10.0 });
            let t = match level {
                1 => RichText::new(text).heading().strong(),
                2 => RichText::new(text).size(19.0).strong(),
                _ => RichText::new(text).size(16.0).strong(),
            };
            ui.label(t);
            ui.add_space(3.0);
        }
        Block::Paragraph(spans) => {
            spans_ui(ui, spans, goto);
            ui.add_space(6.0);
        }
        Block::Bullets(items) => {
            for item in items {
                ui.horizontal_top(|ui| {
                    ui.label("•");
                    ui.vertical(|ui| spans_ui(ui, item, goto));
                });
            }
            ui.add_space(6.0);
        }
        Block::Numbered(items) => {
            for (i, item) in items.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.label(format!("{}.", i + 1));
                    ui.vertical(|ui| spans_ui(ui, item, goto));
                });
            }
            ui.add_space(6.0);
        }
        Block::Quote(spans) => {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(230, 160, 30, 30))
                .stroke(egui::Stroke::new(1.0, super::WARN))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    spans_ui(ui, spans, goto);
                });
            ui.add_space(6.0);
        }
        Block::Code(code) => {
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(RichText::new(code).monospace())
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
            ui.add_space(6.0);
        }
        Block::Table { header, rows } => {
            let cols = header.len().max(1);
            let total = ui.available_width() - 12.0 * cols as f32;
            // The first column holds names and is narrower.
            let first = if cols > 1 { total * 0.26 } else { total };
            let rest = if cols > 1 {
                (total - first) / (cols - 1) as f32
            } else {
                0.0
            };
            egui::Grid::new(("help_table", key.0, key.1))
                .striped(true)
                .num_columns(cols)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for (c, h) in header.iter().enumerate() {
                        cell(ui, h, if c == 0 { first } else { rest }, true, goto);
                    }
                    ui.end_row();
                    for row in rows {
                        for (c, x) in row.iter().enumerate() {
                            cell(ui, x, if c == 0 { first } else { rest }, false, goto);
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(6.0);
        }
        Block::Image { name, alt } => {
            match images.get(name) {
                Some(HelpImage::Ready(tex)) => {
                    let w = ui.available_width().min(MAX_TEXT_WIDTH);
                    ui.add(
                        egui::Image::new(tex)
                            .fit_to_original_size(1.0)
                            .max_width(w)
                            .corner_radius(4),
                    );
                }
                Some(HelpImage::Failed(e)) => {
                    ui.colored_label(super::BAD, format!("(picture not available: {e})"));
                }
                _ => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Loading the picture…").weak());
                    });
                }
            }
            ui.label(RichText::new(alt).weak().italics());
            ui.add_space(8.0);
        }
    }
}

fn cell(ui: &mut egui::Ui, spans: &[Span], width: f32, head: bool, goto: &mut Option<String>) {
    ui.scope(|ui| {
        ui.set_max_width(width.max(60.0));
        if head {
            ui.visuals_mut().override_text_color = Some(ui.visuals().strong_text_color());
        }
        spans_ui(ui, spans, goto);
    });
}

/// Draws spans as wrapped text. A link sets `goto` when clicked.
fn spans_ui(ui: &mut egui::Ui, spans: &[Span], goto: &mut Option<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for s in spans {
            match s {
                Span::Text(t) => {
                    ui.label(t);
                }
                Span::Bold(t) => {
                    ui.label(RichText::new(t).strong());
                }
                Span::Code(t) => {
                    ui.label(
                        RichText::new(t)
                            .monospace()
                            .background_color(ui.visuals().extreme_bg_color),
                    );
                }
                Span::Link { label, page } => {
                    if ui.link(label).clicked() {
                        *goto = Some(page.clone());
                    }
                }
            }
        }
    });
}
