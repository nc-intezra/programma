//! Virtualised, editable hex view.

use eframe::egui::{self, Color32, FontId, Key, RichText, Sense};

use crate::buffer::Buffer;

const COLS: usize = 16;

#[derive(Default)]
pub struct HexView {
    pub cursor: Option<usize>,
    /// First nibble typed for the byte under the cursor.
    pending: Option<u8>,
    /// Scroll so this byte is visible on the next frame.
    pub scroll_to: Option<usize>,
    /// Byte to flag (e.g. first verify mismatch).
    pub mark: Option<usize>,
    pub goto_text: String,
    pub fill_text: String,
    pub editable: bool,
}

impl HexView {
    pub fn new() -> Self {
        Self { fill_text: "FF".into(), editable: true, ..Default::default() }
    }

    pub fn jump(&mut self, addr: usize) {
        self.cursor = Some(addr);
        self.pending = None;
        self.scroll_to = Some(addr);
    }

    /// Toolbar above the view: go-to, fill, info.
    pub fn toolbar(&mut self, ui: &mut egui::Ui, buf: &mut Buffer) {
        ui.horizontal(|ui| {
            ui.label("Go to");
            let r = ui.add(egui::TextEdit::singleline(&mut self.goto_text).desired_width(90.0).hint_text("0x0000"));
            if (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) || ui.button("Go").clicked() {
                if let Some(a) = parse_addr(&self.goto_text) {
                    if a < buf.len() {
                        self.jump(a);
                    }
                }
            }
            ui.separator();
            ui.label("Fill with");
            ui.add(egui::TextEdit::singleline(&mut self.fill_text).desired_width(32.0));
            if ui.button("Fill buffer").on_hover_text("Set every byte of the buffer to this value").clicked() {
                if let Ok(v) = u8::from_str_radix(self.fill_text.trim().trim_start_matches("0x"), 16) {
                    let n = buf.len();
                    buf.fill(0..n, v);
                }
            }
            ui.separator();
            ui.checkbox(&mut self.editable, "Editable");
            if let Some(c) = self.cursor {
                ui.separator();
                ui.monospace(format!("0x{c:08X} = 0x{:02X} ({})", buf.data[c], buf.data[c]));
            }
        });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, buf: &mut Buffer) {
        let len = buf.len();
        if len == 0 {
            ui.label("Select a chip to create a buffer.");
            return;
        }
        if self.cursor.is_some_and(|c| c >= len) {
            self.cursor = None;
        }
        self.keyboard(ui, buf);

        let font = FontId::monospace(13.0);
        let row_h = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
        let rows = len.div_ceil(COLS);
        let addr_digits = if len > 0x1_0000 { 8 } else { 4 };
        let dirty_col = Color32::from_rgb(0xE0, 0x8A, 0x00);
        let mark_col = Color32::from_rgb(0xD0, 0x30, 0x30);

        let mut area = egui::ScrollArea::both().auto_shrink([false, false]);
        if let Some(t) = self.scroll_to.take() {
            let row = t / COLS;
            let spacing = ui.spacing().item_spacing.y;
            area = area.vertical_scroll_offset((row as f32 * (row_h + spacing) - 120.0).max(0.0));
        }
        area.show_rows(ui, row_h, rows, |ui, range| {
            for row in range {
                let base = row * COLS;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(RichText::new(format!("{:0w$X}  ", base, w = addr_digits)).font(font.clone()).weak());
                    for col in 0..COLS {
                        let i = base + col;
                        let sep = if col == 8 { "  " } else { " " };
                        ui.label(RichText::new(sep).font(font.clone()));
                        if i >= len {
                            ui.label(RichText::new("  ").font(font.clone()));
                            continue;
                        }
                        let b = buf.data[i];
                        let text = match self.pending {
                            Some(hi) if self.cursor == Some(i) => format!("{hi:X}_"),
                            _ => format!("{b:02X}"),
                        };
                        let mut rt = RichText::new(text).font(font.clone());
                        if Some(i) == self.mark {
                            rt = rt.color(Color32::WHITE).background_color(mark_col);
                        } else if buf.is_dirty(i) {
                            rt = rt.color(dirty_col);
                        } else if b == 0xFF {
                            rt = rt.weak();
                        }
                        if self.cursor == Some(i) {
                            rt = rt.background_color(ui.visuals().selection.bg_fill).strong();
                        }
                        if ui.add(egui::Label::new(rt).sense(Sense::click())).clicked() {
                            self.cursor = Some(i);
                            self.pending = None;
                        }
                    }
                    ui.label(RichText::new("   ").font(font.clone()));
                    let end = (base + COLS).min(len);
                    let ascii: String = buf.data[base..end]
                        .iter()
                        .map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' })
                        .collect();
                    ui.label(RichText::new(ascii).font(font.clone()).weak());
                });
            }
        });
    }

    fn keyboard(&mut self, ui: &mut egui::Ui, buf: &mut Buffer) {
        let Some(mut c) = self.cursor else { return };
        if ui.ctx().memory(|m| m.focused().is_some()) {
            return; // a text field has the keyboard
        }
        let len = buf.len();
        let events = ui.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Text(t) if self.editable => {
                    for ch in t.chars() {
                        if let Some(d) = ch.to_digit(16) {
                            match self.pending.take() {
                                None => self.pending = Some(d as u8),
                                Some(hi) => {
                                    buf.set(c, (hi << 4) | d as u8);
                                    c = (c + 1).min(len - 1);
                                }
                            }
                        }
                    }
                }
                egui::Event::Key { key, pressed: true, .. } => {
                    self.pending = None;
                    let step = |c: usize, d: isize| (c as isize + d).clamp(0, len as isize - 1) as usize;
                    let page = (COLS * 16) as isize;
                    c = match key {
                        Key::ArrowLeft => step(c, -1),
                        Key::ArrowRight => step(c, 1),
                        Key::ArrowUp => step(c, -(COLS as isize)),
                        Key::ArrowDown => step(c, COLS as isize),
                        Key::PageUp => step(c, -page),
                        Key::PageDown => step(c, page),
                        Key::Home => c - c % COLS,
                        Key::End => (c - c % COLS + COLS - 1).min(len - 1),
                        Key::Escape => {
                            self.cursor = None;
                            return;
                        }
                        _ => c,
                    };
                    if matches!(key, Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown) {
                        self.scroll_to = Some(c);
                    }
                }
                _ => {}
            }
        }
        self.cursor = Some(c);
    }
}

/// Parse an address; always hexadecimal, with or without a `0x` / `$` prefix.
pub fn parse_addr(s: &str) -> Option<usize> {
    let s = s.trim();
    let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).or_else(|| s.strip_prefix('$')).unwrap_or(s);
    usize::from_str_radix(h, 16).ok()
}
