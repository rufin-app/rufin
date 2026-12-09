use gtk::{gdk, glib, graphene, prelude::*, subclass::prelude::*};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

const TRANSITION: Duration = Duration::from_millis(700);
/// The longer side the cover is blurred at before it is drawn over the window.
const BLUR_SIZE: f32 = 512.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Background {
        pub current_paintable: RefCell<Option<gdk::Paintable>>,
        pub current_source: RefCell<Option<gdk::Texture>>,
        pub current_texture: RefCell<Option<gdk::Texture>>,
        pub previous_texture: RefCell<Option<gdk::Texture>>,
        pub current_color: Cell<[f32; 3]>,
        pub previous_color: Cell<[f32; 3]>,
        pub target_color: Cell<[f32; 3]>,
        pub start_time: Cell<Option<Instant>>,
        pub tick_id: RefCell<Option<gtk::TickCallbackId>>,
        pub image: Cell<bool>,
        pub blur: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Background {
        const NAME: &'static str = "RufinFullscreenBackground";
        type Type = super::FullscreenBackground;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Background {
        fn dispose(&self) {
            if let Some(tick) = self.tick_id.borrow_mut().take() {
                tick.remove();
            }
        }
    }

    impl WidgetImpl for Background {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let bounds = graphene::Rect::new(0.0, 0.0, width, height);
            let dark = adw::StyleManager::default().is_dark();
            // The picture spans the window, and this widget shows the part it covers, so the
            // header, the player and the bar each draw their slice of one background.
            let window = obj
                .root()
                .and_then(|root| {
                    let origin = obj.compute_point(&root, &graphene::Point::zero())?;
                    Some(graphene::Rect::new(
                        -origin.x(),
                        -origin.y(),
                        root.width() as f32,
                        root.height() as f32,
                    ))
                })
                .unwrap_or(bounds);

            let t = if let Some(start) = self.start_time.get() {
                let p = if obj.settings().is_gtk_enable_animations() {
                    (start.elapsed().as_secs_f32() / TRANSITION.as_secs_f32()).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                if p >= 1.0 {
                    self.start_time.set(None);
                    self.previous_texture.borrow_mut().take();
                    self.previous_color.set(self.target_color.get());
                    1.0
                } else {
                    p * p * (3.0 - 2.0 * p) // smoothstep
                }
            } else {
                1.0
            };

            let [r0, g0, b0] = self.previous_color.get();
            let [r1, g1, b1] = self.target_color.get();
            let color = [r0 + (r1 - r0) * t, g0 + (g1 - g0) * t, b0 + (b1 - b0) * t];
            self.current_color.set(color);

            // The cover's color, darkened under the dark style's light text and paled under the
            // light style's dark text, keeping enough of it to show.
            let tone = |c: f32| {
                if dark {
                    c * 0.22
                } else {
                    1.0 - (1.0 - c) * 0.45
                }
            };
            snapshot.append_color(
                &gdk::RGBA::new(tone(color[0]), tone(color[1]), tone(color[2]), 1.0),
                &bounds,
            );

            if self.image.get() {
                let base_opacity = 0.25;
                let blur = self.blur.get();
                if t < 1.0
                    && let Some(prev) = self.previous_texture.borrow().as_ref()
                {
                    draw_cover(
                        snapshot,
                        &blurred(obj.upcast_ref(), prev, blur),
                        &bounds,
                        base_opacity * (1.0 - t),
                        &window,
                    );
                }
                if let Some(curr) = self.current_texture.borrow().as_ref() {
                    draw_cover(
                        snapshot,
                        &blurred(obj.upcast_ref(), curr, blur),
                        &bounds,
                        base_opacity * t,
                        &window,
                    );
                }
            }
        }
    }

    /// The cover blurred once at a small size and kept for the header's, the player's and the
    /// bar's slices. Scaled over the window it stays smooth, where blurring the window-sized
    /// cover would cost again each time a slice redraws.
    fn blurred(widget: &gtk::Widget, texture: &gdk::Texture, blur: f64) -> gdk::Texture {
        thread_local! {
            static BLURRED: RefCell<Vec<(gdk::Texture, u64, gdk::Texture)>> =
                const { RefCell::new(Vec::new()) };
        }
        if blur <= 0.0 {
            return texture.clone();
        }
        let key = blur.to_bits();
        let kept = BLURRED.with_borrow(|kept| {
            kept.iter()
                .find(|(source, blur, _)| source == texture && *blur == key)
                .map(|(_, _, blurred)| blurred.clone())
        });
        if let Some(kept) = kept {
            return kept;
        }
        let Some(renderer) = widget.native().and_then(|native| native.renderer()) else {
            return texture.clone();
        };
        let (width, height) = (texture.width() as f32, texture.height() as f32);
        let fit = BLUR_SIZE / width.max(height);
        let (width, height) = ((width * fit).max(1.0), (height * fit).max(1.0));
        let sigma = blur as f32 * width.max(height);
        // Drawn past its edges, so the blur reaches more cover there and not the transparency
        // around it.
        let reach = 3.0 * sigma;
        let bounds = graphene::Rect::new(0.0, 0.0, width, height);
        let snapshot = gtk::Snapshot::new();
        snapshot.push_clip(&bounds);
        // GSK takes a blur's radius, twice its standard deviation.
        snapshot.push_blur(f64::from(2.0 * sigma));
        snapshot.append_texture(
            texture,
            &graphene::Rect::new(-reach, -reach, width + 2.0 * reach, height + 2.0 * reach),
        );
        snapshot.pop();
        snapshot.pop();
        let Some(node) = snapshot.to_node() else {
            return texture.clone();
        };
        let blurred = renderer.render_texture(node, Some(&bounds));
        // The cover and the one it crossfades from.
        BLURRED.with_borrow_mut(|kept| {
            if kept.len() >= 2 {
                kept.remove(0);
            }
            kept.push((texture.clone(), key, blurred.clone()));
        });
        blurred
    }

    fn draw_cover(
        snapshot: &gtk::Snapshot,
        texture: &gdk::Texture,
        bounds: &graphene::Rect,
        opacity: f32,
        window: &graphene::Rect,
    ) {
        if opacity <= 0.001 {
            return;
        }
        let (width, height) = (window.width(), window.height());
        let scale = (width / texture.width() as f32).max(height / texture.height() as f32);
        let (w, h) = (
            texture.width() as f32 * scale,
            texture.height() as f32 * scale,
        );
        snapshot.push_clip(bounds);
        snapshot.push_opacity(f64::from(opacity));
        snapshot.append_texture(
            texture,
            &graphene::Rect::new(
                window.x() + (width - w) / 2.0,
                window.y() + (height - h) / 2.0,
                w,
                h,
            ),
        );
        snapshot.pop();
        snapshot.pop();
    }
}

glib::wrapper! {
    pub struct FullscreenBackground(ObjectSubclass<imp::Background>)
        @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl FullscreenBackground {
    pub fn color(&self) -> [f32; 3] {
        self.imp().target_color.get()
    }

    pub fn new() -> Self {
        glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .property("can-target", false)
            .build()
    }

    /// Shows `paintable`'s cover, behind its colour when `image`, blurred by `blur` of its size.
    pub fn update(&self, paintable: Option<gdk::Paintable>, image: bool, blur: f64) {
        let imp = self.imp();
        let paintable_same = match (&*imp.current_paintable.borrow(), &paintable) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        };
        let image_changed = imp.image.replace(image) != image;
        let blur_changed = imp.blur.replace(blur) != blur;
        if paintable_same && !image_changed && !blur_changed {
            return;
        }
        *imp.current_paintable.borrow_mut() = paintable.clone();
        let texture = paintable.and_then(|p| p.current_image().downcast::<gdk::Texture>().ok());
        if *imp.current_source.borrow() != texture {
            *imp.current_source.borrow_mut() = texture.clone();
            let mut color = [0.0; 3];
            let bg_texture = texture.clone();
            if let Some(texture) = &texture {
                let mut downloader = gdk::TextureDownloader::new(texture);
                downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
                let (bytes, stride) = downloader.download_bytes();
                let mut count = 0.0;
                let tw = texture.width() as usize;
                let th = texture.height() as usize;
                for y in (0..th).step_by((th / 32).max(1)) {
                    for x in (0..tw).step_by((tw / 32).max(1)) {
                        let pixel = &bytes[y * stride + x * 4..][..4];
                        let alpha = f32::from(pixel[3]) / 255.0;
                        for channel in 0..3 {
                            color[channel] += f32::from(pixel[channel]) / 255.0 * alpha;
                        }
                        count += alpha;
                    }
                }
                if count > 0.0 {
                    for c in &mut color {
                        *c /= count;
                    }
                }
            }

            let target = imp.target_color.get();
            let color_distance = (color[0] - target[0]).abs()
                + (color[1] - target[1]).abs()
                + (color[2] - target[2]).abs();

            let fading = imp
                .start_time
                .get()
                .is_some_and(|start| start.elapsed() < TRANSITION);
            if fading {
                // A cover that comes during a crossfade, such as the full one after its
                // preview, is what it fades to; the one leaving goes on leaving.
                imp.target_color.set(color);
                *imp.current_texture.borrow_mut() = bg_texture;
            } else if imp.current_texture.borrow().is_none() || color_distance < 0.03 {
                // The first cover, or the same one again, shows at once.
                imp.previous_color.set(color);
                imp.current_color.set(color);
                imp.target_color.set(color);
                *imp.current_texture.borrow_mut() = bg_texture;
                imp.previous_texture.borrow_mut().take();
                imp.start_time.set(None);
            } else {
                imp.previous_color.set(imp.current_color.get());
                *imp.previous_texture.borrow_mut() = imp.current_texture.borrow().clone();
                imp.target_color.set(color);
                *imp.current_texture.borrow_mut() = bg_texture;
                imp.start_time.set(Some(Instant::now()));
                self.ensure_tick();
            }
        }
        imp.image.set(image);
        self.queue_draw();
    }

    fn ensure_tick(&self) {
        let imp = self.imp();
        if imp.tick_id.borrow().is_none() {
            // Ends by time, since an unmapped background never snapshots.
            let tick = self.add_tick_callback(|widget, _frame_clock| {
                let imp = widget.imp();
                if let Some(start) = imp.start_time.get() {
                    widget.queue_draw();
                    if start.elapsed() < TRANSITION {
                        return glib::ControlFlow::Continue;
                    }
                }
                *imp.tick_id.borrow_mut() = None;
                glib::ControlFlow::Break
            });
            *imp.tick_id.borrow_mut() = Some(tick);
        }
    }
}
