//! The window drawn without a window: every screen laid out by egui, painted into memory by a few dozen lines
//! of rasteriser, and written out as a PNG -- so what it looks like can be checked on a machine with no
//! display, or without anybody's desktop being touched to find out. The rasteriser is the installer's.
//!
//! The painting is the same arithmetic egui's own OpenGL painter does: vertex colour times texture in gamma
//! space, premultiplied, blended one-minus-source-alpha. It does not antialias -- egui's shapes are feathered
//! at their edges already, which is what the GPU is relied on for anyway.
//!
//! `cargo test --lib -- --ignored the_window_drawn` writes the pictures into the folder
//! NOCTORIUM_RENDER_TO names, or into noctorium-stats-render in the temporary folder. The tests that are not
//! ignored lay every screen out and read back what a screen reader would be told, which is quick and needs
//! no pictures.

use super::*;
use crate::store::Places;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A texture as egui has described it so far.
struct Texture {
    size: [usize; 2],
    pixels: Vec<egui::Color32>,
}

impl Texture {
    /// Bilinear, clamped at the edges, as the painter's sampler is.
    fn sample(&self, uv: egui::Pos2) -> [f32; 4] {
        let [w, h] = self.size;
        let x = (uv.x * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let y = (uv.y * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |x: usize, y: usize| {
            let c = self.pixels[y * w + x];
            [c.r(), c.g(), c.b(), c.a()].map(|v| v as f32 / 255.0)
        };
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            top + (bottom - top) * fy
        })
    }
}

/// One frame, as pixels, and what AccessKit was told about it.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    rgba: Vec<[f32; 4]>,
    pub accessible: Vec<egui::accesskit::Node>,
}

/// Lays out [draw] in a window of [size] points, a few frames running so everything that measures itself
/// has, and paints the last of them at [scale] pixels a point when [paint] says to. [draw] says whether the
/// window has settled; until it has, frames go on being drawn, a little apart, for up to a minute -- which is
/// what lets a window waiting on a real service be drawn once the answer is in.
pub fn render(
    size: egui::Vec2,
    scale: f32,
    paint: bool,
    mut draw: impl FnMut(&egui::Context) -> bool,
) -> Picture {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    // Before the first frame, as eframe does: fonts given during a frame only arrive with the next one.
    theme::install(&ctx);
    let mut textures: HashMap<egui::TextureId, Texture> = HashMap::new();
    let mut primitives = Vec::new();
    let mut accessible = Vec::new();
    let started = std::time::Instant::now();
    let mut settled_for = 0;
    let mut frame = 0;
    while settled_for < 5 {
        frame += 1;
        if frame > 5 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            time: Some(1.0 + frame as f64 / 60.0),
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        let mut settled = false;
        let output = ctx.run(input, |ctx| settled = draw(ctx));
        settled_for = if settled { settled_for + 1 } else { 0 };
        assert!(started.elapsed().as_secs() < 60, "the window never settled");
        for (id, delta) in &output.textures_delta.set {
            let egui::ImageData::Color(image) = &delta.image;
            match delta.pos {
                None => {
                    textures.insert(
                        *id,
                        Texture {
                            size: image.size,
                            pixels: image.pixels.clone(),
                        },
                    );
                }
                Some([left, top]) => {
                    let texture = textures
                        .get_mut(id)
                        .expect("a patch of a texture never set");
                    for y in 0..image.size[1] {
                        for x in 0..image.size[0] {
                            texture.pixels[(top + y) * texture.size[0] + left + x] =
                                image.pixels[y * image.size[0] + x];
                        }
                    }
                }
            }
        }
        if let Some(update) = output.platform_output.accesskit_update {
            accessible = update.nodes.into_iter().map(|(_, node)| node).collect();
        }
        primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    }

    let width = (size.x * scale).round() as usize;
    let height = (size.y * scale).round() as usize;
    let mut picture = Picture {
        width,
        height,
        rgba: vec![[0.0, 0.0, 0.0, 1.0]; width * height],
        accessible,
    };
    if paint {
        for clipped in &primitives {
            if let egui::epaint::Primitive::Mesh(mesh) = &clipped.primitive {
                if let Some(texture) = textures.get(&mesh.texture_id) {
                    picture.mesh(mesh, texture, clipped.clip_rect, scale);
                }
            }
        }
    }
    picture
}

impl Picture {
    fn mesh(&mut self, mesh: &egui::Mesh, texture: &Texture, clip: egui::Rect, scale: f32) {
        let left = ((clip.min.x * scale).floor().max(0.0)) as usize;
        let top = ((clip.min.y * scale).floor().max(0.0)) as usize;
        let right = ((clip.max.x * scale).ceil().max(0.0) as usize).min(self.width);
        let bottom = ((clip.max.y * scale).ceil().max(0.0) as usize).min(self.height);
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = [0, 1, 2].map(|i| &mesh.vertices[triangle[i] as usize]);
            let [pa, pb, pc] = [a, b, c].map(|v| v.pos * scale);
            let edge = |p: egui::Pos2, q: egui::Pos2, r: egui::Pos2| {
                (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x)
            };
            let area = edge(pa, pb, pc);
            if area.abs() < 1e-9 {
                continue;
            }
            let x0 = (pa.x.min(pb.x).min(pc.x).floor().max(0.0) as usize).max(left);
            let y0 = (pa.y.min(pb.y).min(pc.y).floor().max(0.0) as usize).max(top);
            let x1 = ((pa.x.max(pb.x).max(pc.x).ceil().max(0.0)) as usize + 1).min(right);
            let y1 = ((pa.y.max(pb.y).max(pc.y).ceil().max(0.0)) as usize + 1).min(bottom);
            let colour = |v: &egui::epaint::Vertex| {
                [v.color.r(), v.color.g(), v.color.b(), v.color.a()].map(|c| c as f32 / 255.0)
            };
            let (ca, cb, cc) = (colour(a), colour(b), colour(c));
            for y in y0..y1 {
                for x in x0..x1 {
                    // A hair off the pixel's centre, so a point never lies exactly on the edge two triangles
                    // share, and is painted by one of them rather than by both or neither.
                    let p = egui::pos2(x as f32 + 0.500_37, y as f32 + 0.500_61);
                    let wa = edge(pb, pc, p) / area;
                    let wb = edge(pc, pa, p) / area;
                    let wc = 1.0 - wa - wb;
                    if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                        continue;
                    }
                    let uv = egui::pos2(
                        a.uv.x * wa + b.uv.x * wb + c.uv.x * wc,
                        a.uv.y * wa + b.uv.y * wb + c.uv.y * wc,
                    );
                    let texel = texture.sample(uv);
                    let source: [f32; 4] =
                        std::array::from_fn(|i| (ca[i] * wa + cb[i] * wb + cc[i] * wc) * texel[i]);
                    let pixel = &mut self.rgba[y * self.width + x];
                    for i in 0..4 {
                        pixel[i] = source[i] + pixel[i] * (1.0 - source[3]);
                    }
                }
            }
        }
    }

    pub fn save(&self, path: &Path) {
        let bytes: Vec<u8> = self
            .rgba
            .iter()
            .flat_map(|pixel| pixel.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8))
            .collect();
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut encoder = png::Encoder::new(file, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&bytes)
            .unwrap();
    }

    /// Whether anything on screen says [text], as its label or its value.
    pub fn says(&self, text: &str) -> bool {
        self.accessible.iter().any(|node| {
            node.label().is_some_and(|l| l.contains(text))
                || node.value().is_some_and(|v| v.contains(text))
        })
    }
}

// ------------------------------------------------------------------------------------------ the screens

/// A window signed in as an invented listener, with nothing leaving the machine.
fn signed_in(ctx: &egui::Context) -> App {
    let folder =
        std::env::temp_dir().join(format!("noctorium-account-render-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let start = Start {
        token: Some(("token".into(), crate::store::Kept::Keyring)),
        settings: Settings::default(),
    };
    let mut app = App::new(
        ctx,
        "http://localhost:3000".into(),
        Places::at(folder),
        start,
        Effects::Recorded(Vec::new()),
    );
    let user = serde_json::json!({
        "id": 7, "email": "robin@example.test", "displayName": "Robin Vale", "avatarUrl": null, "hasPassword": true,
        "twoStep": { "totp": true, "telegram": false }, "linked": { "discord": true, "telegram": false },
        "username": "robin", "private": false, "people": { "friends": 1, "followers": 2, "following": 1 }
    });
    app.called(ctx, Purpose::Me, Ok(serde_json::json!({ "user": user })));
    app.act(Action::ShowPeople(List::Followers));
    let person = |username: &str, name: &str, friends: bool| serde_json::json!({ "username": username, "name": name, "private": true, "following": friends, "followsYou": true, "friends": friends });
    app.called(ctx, Purpose::People(1), Ok(serde_json::json!({ "people": [person("bo", "Bo Marsh", true), person("ivy.k", "Ivy Kestrel", false)] })));
    app.called(ctx, Purpose::Scrobblers, Ok(serde_json::json!({ "lastfm": { "username": "robinvale", "sessionKey": "k" }, "listenbrainz": null })));
    app
}

#[test]
fn the_account_page_lays_out_every_card() {
    let mut app = None;
    let picture = render(egui::vec2(820.0, 2400.0), 1.0, false, |ctx| {
        app.get_or_insert_with(|| signed_in(ctx)).ui(ctx);
        true
    });
    for words in [
        "Robin Vale",
        "Profile",
        "Followers 2",
        "@bo · Friends",
        "Follow back",
        "Two-step verification",
        "Scrobbling",
        "Linked as robinvale",
        "Delete the account",
    ] {
        assert!(picture.says(words), "missing: {words}");
    }
}

/// `cargo test --lib -- --ignored the_account_page_drawn` writes the picture into NOCTORIUM_RENDER_TO, or the temporary folder.
#[test]
#[ignore]
fn the_account_page_drawn() {
    let folder: PathBuf = std::env::var_os("NOCTORIUM_RENDER_TO")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("noctorium-account-render"));
    std::fs::create_dir_all(&folder).unwrap();
    let mut app = None;
    let picture = render(egui::vec2(820.0, 2300.0), 1.0, true, |ctx| {
        app.get_or_insert_with(|| signed_in(ctx)).ui(ctx);
        true
    });
    picture.save(&folder.join("account.png"));
}
