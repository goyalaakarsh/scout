use eframe::egui::{self, epaint::Vertex, Color32, Mesh, Painter, Pos2, Rect, Stroke, Vec2};
use crate::scanner::{format_bytes, DirStats, FileEntry};
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct TreeHit {
    pub rect: Rect,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub parent_size: u64,
    pub is_dir: bool,
    pub zoom_dir: Option<String>,
}

#[derive(Clone, Debug)]
struct ChildNode {
    path: String,
    name: String,
    size: u64,
    is_dir: bool,
    color: Color32,
}

/// Paints a WizTree-style recursive nested cushion-shaded treemap directly using `painter`
/// and returns hit-test rectangles for hover tooltips & click-to-zoom.
pub fn paint_nested_treemap(
    painter: &Painter,
    bounds: Rect,
    dir_path: &str,
    dirs: &HashMap<String, DirStats>,
    files: &[FileEntry],
    hits: &mut Vec<TreeHit>,
    depth: usize,
) {
    let Some(st) = dirs.get(dir_path) else {
        return;
    };
    if st.total_size == 0 || bounds.width() < 3.0 || bounds.height() < 3.0 {
        return;
    }

    let mut items: Vec<ChildNode> = Vec::with_capacity(st.children_dirs.len() + st.direct_files.len());
    for d in &st.children_dirs {
        if let Some(ds) = dirs.get(d) {
            if ds.total_size > 0 {
                let name = Path::new(d)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| d.clone());
                items.push(ChildNode {
                    path: d.clone(),
                    name,
                    size: ds.total_size,
                    is_dir: true,
                    color: Color32::from_rgb(44, 52, 60),
                });
            }
        }
    }
    for &fi in &st.direct_files {
        let f = &files[fi];
        if f.size > 0 {
            items.push(ChildNode {
                path: f.path.clone(),
                name: f.name.clone(),
                size: f.size,
                is_dir: false,
                color: f.category.color(),
            });
        }
    }

    if items.is_empty() {
        return;
    }
    items.sort_by(|a, b| b.size.cmp(&a.size));

    // Cap children per container so huge dirs stay 60fps
    let max_items = if depth == 0 { 120 } else if depth == 1 { 80 } else { 40 };
    if items.len() > max_items {
        items.truncate(max_items);
    }

    let parent_size = st.total_size.max(1);
    let rects = squarify_rects(&items, bounds);

    for (item, rect) in items.iter().zip(rects.into_iter()) {
        if rect.width() < 2.0 || rect.height() < 2.0 {
            continue;
        }
        let inner = rect.shrink(0.5);
        if item.is_dir && depth < 6 && inner.width() >= 18.0 && inner.height() >= 18.0 {
            // Subtle dark container frame
            painter.rect_filled(inner, 0.0, Color32::from_rgb(20, 22, 24));
            painter.rect_stroke(inner, 0.0, Stroke::new(1.0, Color32::from_rgb(38, 42, 46)), egui::StrokeKind::Inside);

            let show_header = inner.width() >= 68.0 && inner.height() >= 34.0;
            let content_rect = if show_header {
                let hdr_h = 14.0;
                let hdr = format!("{}\\ ({})", truncate_str(&item.name, 24), format_bytes(item.size));
                painter.text(
                    inner.min + Vec2::new(3.0, 1.0),
                    egui::Align2::LEFT_TOP,
                    hdr,
                    egui::FontId::proportional(10.0),
                    Color32::from_rgb(218, 224, 220),
                );
                Rect::from_min_max(
                    Pos2::new(inner.min.x + 1.0, inner.min.y + hdr_h),
                    Pos2::new(inner.max.x - 1.0, inner.max.y - 1.0),
                )
            } else {
                inner.shrink(1.0)
            };

            let before = hits.len();
            paint_nested_treemap(painter, content_rect, &item.path, dirs, files, hits, depth + 1);
            // If container had no visible nested leaves, still register it as a clickable hit
            if hits.len() == before {
                draw_cushion_rect(painter, content_rect, item.color);
                hits.push(TreeHit {
                    rect: inner,
                    path: item.path.clone(),
                    name: item.name.clone(),
                    size: item.size,
                    parent_size,
                    is_dir: true,
                    zoom_dir: Some(item.path.clone()),
                });
            }
        } else {
            // Cushion-shaded leaf block (WizTree signature look!)
            draw_cushion_rect(painter, inner, item.color);
            if inner.width() >= 58.0 && inner.height() >= 26.0 {
                let label = format!("{}\n({})", truncate_str(&item.name, 22), format_bytes(item.size));
                painter.text(
                    inner.min + Vec2::new(4.0, 2.0),
                    egui::Align2::LEFT_TOP,
                    label,
                    egui::FontId::proportional(10.0),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 235),
                );
            }
            hits.push(TreeHit {
                rect: inner,
                path: item.path.clone(),
                name: item.name.clone(),
                size: item.size,
                parent_size,
                is_dir: item.is_dir,
                zoom_dir: if item.is_dir { Some(item.path.clone()) } else { Some(dir_path.to_string()) },
            });
        }
    }
}

/// Draws a fast 5-vertex radial cushion-shaded rectangle (highlight center top-left, dark edges).
fn draw_cushion_rect(painter: &Painter, rect: Rect, base: Color32) {
    if rect.width() < 1.5 || rect.height() < 1.5 {
        return;
    }
    let bright = scale_rgb(base, 1.32);
    let mid = scale_rgb(base, 0.85);
    let dark = scale_rgb(base, 0.34);

    let mut mesh = Mesh::default();
    let cx = rect.min.x + rect.width() * 0.36;
    let cy = rect.min.y + rect.height() * 0.34;
    let uv = egui::epaint::WHITE_UV;

    mesh.vertices.push(Vertex { pos: Pos2::new(cx, cy), uv, color: bright });
    mesh.vertices.push(Vertex { pos: rect.left_top(), uv, color: mid });
    mesh.vertices.push(Vertex { pos: rect.right_top(), uv, color: dark });
    mesh.vertices.push(Vertex { pos: rect.right_bottom(), uv, color: dark });
    mesh.vertices.push(Vertex { pos: rect.left_bottom(), uv, color: mid });

    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    mesh.add_triangle(0, 3, 4);
    mesh.add_triangle(0, 4, 1);

    painter.add(mesh);
    if rect.width() >= 4.0 && rect.height() >= 4.0 {
        painter.rect_stroke(rect, 0.0, Stroke::new(0.6, Color32::from_rgba_unmultiplied(0, 0, 0, 160)), egui::StrokeKind::Inside);
    }
}

fn scale_rgb(c: Color32, f: f32) -> Color32 {
    let r = (c.r() as f32 * f).clamp(0.0, 255.0) as u8;
    let g = (c.g() as f32 * f).clamp(0.0, 255.0) as u8;
    let b = (c.b() as f32 * f).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(r, g, b)
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn squarify_rects(items: &[ChildNode], bounds: Rect) -> Vec<Rect> {
    let mut out = vec![Rect::NOTHING; items.len()];
    let total: u64 = items.iter().map(|i| i.size).sum();
    if total == 0 || items.is_empty() || bounds.width() <= 1.0 || bounds.height() <= 1.0 {
        return out;
    }

    let mut remaining = bounds;
    let mut idx = 0usize;
    let mut rem_total = total as f64;

    while idx < items.len() && remaining.width() > 1.0 && remaining.height() > 1.0 {
        let w = remaining.width() as f64;
        let h = remaining.height() as f64;
        let short_side = w.min(h);
        let is_horizontal = w >= h;

        let mut row: Vec<usize> = Vec::new();
        let mut row_sum = 0.0f64;
        let mut best_ratio = f64::MAX;

        while idx < items.len() {
            let val = items[idx].size as f64;
            if val <= 0.0 {
                idx += 1;
                continue;
            }
            row.push(idx);
            let new_sum = row_sum + val;
            let ratio = worst_ratio(&row, items, new_sum, rem_total, w * h, short_side);
            if ratio <= best_ratio || row.len() == 1 {
                best_ratio = ratio;
                row_sum = new_sum;
                idx += 1;
            } else {
                row.pop();
                break;
            }
        }

        if row.is_empty() || row_sum <= 0.0 {
            break;
        }

        let frac = (row_sum / rem_total).clamp(0.0, 1.0);
        if is_horizontal {
            let strip_w = (remaining.width() as f64 * frac) as f32;
            let mut y = remaining.min.y;
            for &i in &row {
                let item_h = (remaining.height() as f64 * (items[i].size as f64 / row_sum)) as f32;
                out[i] = Rect::from_min_max(
                    Pos2::new(remaining.min.x, y),
                    Pos2::new((remaining.min.x + strip_w).min(remaining.max.x), (y + item_h).min(remaining.max.y)),
                );
                y += item_h;
            }
            remaining = Rect::from_min_max(Pos2::new(remaining.min.x + strip_w, remaining.min.y), remaining.max);
        } else {
            let strip_h = (remaining.height() as f64 * frac) as f32;
            let mut x = remaining.min.x;
            for &i in &row {
                let item_w = (remaining.width() as f64 * (items[i].size as f64 / row_sum)) as f32;
                out[i] = Rect::from_min_max(
                    Pos2::new(x, remaining.min.y),
                    Pos2::new((x + item_w).min(remaining.max.x), (remaining.min.y + strip_h).min(remaining.max.y)),
                );
                x += item_w;
            }
            remaining = Rect::from_min_max(Pos2::new(remaining.min.x, remaining.min.y + strip_h), remaining.max);
        }
        rem_total = (rem_total - row_sum).max(1.0);
    }

    out
}

fn worst_ratio(row: &[usize], items: &[ChildNode], row_sum: f64, total_val: f64, total_area: f64, side: f64) -> f64 {
    if side <= 0.0 || row_sum <= 0.0 || total_val <= 0.0 {
        return f64::MAX;
    }
    let scale = total_area / total_val;
    let s = row_sum * scale;
    let s2 = s * s;
    let side2 = side * side;
    let mut worst = 0.0f64;
    for &i in row {
        let a = (items[i].size as f64 * scale).max(1e-9);
        let r = (side2 * a / s2).max(s2 / (side2 * a));
        if r > worst {
            worst = r;
        }
    }
    worst
}
