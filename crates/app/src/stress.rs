//! Every feature of the application at its largest realistic load, with no
//! window and no GPU: `Context::run_ui` plus tessellation, which is what
//! `cpu_usage` reports in the real one.
//!
//! Ignored by default. One stage per process, so that peak memory belongs to
//! that stage: `STAGE=open SIZE=1000 cargo test -p draft-app --release -- \
//! --ignored --exact app::stress::run --nocapture`

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase, Vec2};

use super::*;

const VIEW: Vec2 = Vec2::new(1400.0, 900.0);

struct Rig {
    ctx: egui::Context,
    app: App,
    frame: eframe::Frame,
    now: f64,
    stage: String,
    size: String,
    /// What the last frame asked for: how long until it wants another.
    again: Duration,
}

fn memory(key: &str) -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
        .map_or(0.0, |kb: f64| kb / 1024.0)
}

impl Rig {
    fn new(stage: &str, size: &str) -> Self {
        let ctx = egui::Context::default();
        let app = App::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            Startup::default(),
        );
        let mut rig = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            now: 1.0,
            stage: stage.to_owned(),
            size: size.to_owned(),
            again: Duration::ZERO,
        };
        rig.settle();
        rig
    }

    fn frame(&mut self, events: Vec<Event>) -> f64 {
        let modifiers = events
            .iter()
            .find_map(|e| match e {
                Event::Key { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        let mut events = events;
        events.insert(0, Event::ModifiersChanged(modifiers));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, VIEW)),
            max_texture_side: Some(8192),
            time: Some(self.now),
            focused: true,
            events,
            ..Default::default()
        };
        let started = Instant::now();
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_ui(input, |ui| eframe::App::ui(app, ui, frame));
        self.again = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        // There is no renderer to hand them to, and debug builds insist.
        out.textures_delta.clear();
        std::hint::black_box(self.ctx.tessellate(out.shapes, out.pixels_per_point));
        self.now += 1.0 / 60.0;
        started.elapsed().as_secs_f64() * 1000.0
    }

    fn settle(&mut self) {
        for _ in 0..90 {
            self.frame(Vec::new());
        }
    }

    /// Runs `frames` frames, then reports their cost as one line.
    fn step(&mut self, name: &str, frames: usize, mut events: impl FnMut(usize) -> Vec<Event>) {
        let _ = std::fs::write("/proc/self/clear_refs", "5");
        let mut ms: Vec<f64> = (0..frames).map(|i| self.frame(events(i))).collect();
        self.report(name, &mut ms);
    }

    /// One call that is not a frame.
    fn once<T>(&mut self, name: &str, work: impl FnOnce(&mut Self) -> T) -> T {
        let _ = std::fs::write("/proc/self/clear_refs", "5");
        let started = Instant::now();
        let out = work(self);
        let mut ms = vec![started.elapsed().as_secs_f64() * 1000.0];
        self.report(name, &mut ms);
        out
    }

    fn report(&self, name: &str, ms: &mut [f64]) {
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
        println!(
            "PERF {{\"stage\":\"{}\",\"size\":\"{}\",\"step\":\"{name}\",\"n\":{},\"p50\":{:.2},\
             \"p95\":{:.2},\"max\":{:.2},\"total\":{:.1},\"mb\":{:.0},\"peak\":{:.0}}}",
            self.stage,
            self.size,
            ms.len(),
            at(0.5),
            at(0.95),
            at(1.0),
            ms.iter().sum::<f64>(),
            memory("VmRSS:"),
            memory("VmHWM:"),
        );
    }

    fn open(&mut self, sql: String) {
        self.app.load("stress.sql", sql);
        self.settle();
    }

    fn view(&self) -> Rect {
        self.app.last_view
    }

    /// The table nearest the middle of the diagram, framed at `zoom`.
    fn look(&mut self, zoom: f32) -> usize {
        let middle = self.app.doc.bounds().center();
        let nearest = (0..self.app.doc.schema.tables.len())
            .min_by(|a, b| {
                let far = |i: usize| {
                    let rect = self.app.doc.table_rect(i).unwrap();
                    rect.center().distance(middle)
                };
                far(*a).total_cmp(&far(*b))
            })
            .unwrap();
        self.go(nearest, zoom);
        nearest
    }

    fn go(&mut self, table: usize, zoom: f32) {
        let rect = self.app.doc.table_rect(table).unwrap();
        self.app.camera.zoom = zoom;
        self.app
            .camera
            .look_at(rect.min + Vec2::new(60.0, 40.0), self.view());
        self.settle();
    }

    fn fit(&mut self) {
        self.app.fit_pending = true;
        self.settle();
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn wheel(delta: Vec2) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    }
}

/// `SIZE`: a number of tables, a file, or one of the awkward shapes.
fn schema(size: &str) -> String {
    let (shape, n) = size.split_once('-').unwrap_or(("tables", size));
    let count = || n.parse::<usize>().expect("a count");
    match shape {
        "tables" => bench::synthetic_sql(count()),
        // One table with this many columns.
        "wide" => {
            let columns: String = (0..count())
                .map(|i| format!(",\n  column_name_{i} varchar(255) NOT NULL DEFAULT ''"))
                .collect();
            format!("CREATE TABLE wide (\n  id bigint PRIMARY KEY{columns}\n);\n")
        }
        // Everything references one table, twice.
        "hub" => (0..count()).fold(
            "CREATE TABLE users (id bigint PRIMARY KEY, name text);\n".to_owned(),
            |sql, i| {
                sql + &format!(
                    "CREATE TABLE child_{i} (id bigint PRIMARY KEY, \
                     created_by bigint REFERENCES users(id), \
                     updated_by bigint REFERENCES users(id));\n"
                )
            },
        ),
        // No relations at all.
        "loose" => (0..count())
            .map(|i| format!("CREATE TABLE loose_{i} (id bigint PRIMARY KEY, name text);\n"))
            .collect(),
        // A dump that brought its rows along, this many megabytes of them.
        "dump" => {
            let mut sql = bench::synthetic_sql(100);
            let mut i = 0;
            while sql.len() < count() * 1_000_000 {
                sql.push_str(&format!("INSERT INTO table_{} VALUES ", i % 100));
                for row in 0..200 {
                    let comma = if row == 0 { "" } else { "," };
                    sql.push_str(&format!(
                        "{comma}({i}{row},'some text; with a semicolon','2026-12-24 10:00:00',NULL)"
                    ));
                }
                sql.push_str(";\n");
                i += 1;
            }
            sql
        }
        "han" => (0..count())
            .map(|i| {
                format!(
                    "CREATE TABLE 訂單明細_{i} (編號 bigint PRIMARY KEY, 客戶名稱 text, \
                     上層 bigint REFERENCES 訂單明細_{}(編號));\n",
                    i / 3
                )
            })
            .collect(),
        _ => panic!("no such shape: {shape}"),
    }
}

/// Laying out a script costs two hundred bytes for every character of it, and a
/// browser tab has four gigabytes: a 20 MB dump ended the page. Past the limit
/// the pane shows the lines on screen, and the script stays whole.
#[test]
fn a_dump_pasted_into_the_pane_is_read_and_not_laid_out() {
    let sql = schema("dump-2");
    let mut rig = Rig::new("test", "");
    let at = Pos2::new(120.0, 120.0);
    rig.frame(vec![Event::PointerMoved(at)]);
    rig.frame(vec![button(at, true)]);
    rig.frame(vec![button(at, false)]);
    rig.frame(vec![key(Key::A, Modifiers::COMMAND)]);
    rig.frame(vec![Event::Paste(sql.clone())]);
    rig.settle();
    rig.frame(vec![Event::Text("typed".to_owned())]);
    rig.settle();
    assert!(rig.app.doc.sql == sql, "the script changed");
    assert_eq!(rig.app.doc.schema.tables.len(), 100);

    let ctx = rig.ctx.clone();
    let name = rig.app.doc.schema.tables[0].name.clone();
    let edit = draft_model::rename_table(&rig.app.doc.schema, &name, "renamed").unwrap();
    assert!(rig.app.splice(&ctx, &edit), "the diagram still edits it");
    assert!(rig.app.doc.sql.contains("renamed"));

    rig.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
    rig.frame(vec![key(Key::Z, Modifiers::COMMAND)]);
    rig.settle();
    assert_ne!(
        rig.app.doc.schema.tables.len(),
        100,
        "undo reached the sample"
    );
}

#[test]
#[ignore = "a measurement, not a check"]
fn run() {
    let stage = std::env::var("STAGE").expect("STAGE");
    let size = std::env::var("SIZE").unwrap_or_else(|_| "1000".to_owned());
    let mut rig = Rig::new(&stage, &size);
    let sql = schema(&size);
    let command = Modifiers::COMMAND;

    match stage.as_str() {
        "core" => core(&mut rig, &sql),
        "open" => {
            rig.app.load("stress.sql", sql);
            rig.step("first frame", 1, |_| Vec::new());
            rig.step("second frame", 1, |_| Vec::new());
            rig.step("until quiet", 60, |_| Vec::new());
            rig.step("quiet frame", 30, |_| Vec::new());
            println!("quiet: next frame in {:?}", rig.again);
            rig.app.settings.show_editor = false;
            rig.step("frame, no SQL pane", 30, |_| Vec::new());
        }
        "camera" => {
            rig.open(sql);
            let middle = rig.view().center();
            rig.step("hover, whole diagram", 120, |i| {
                vec![Event::PointerMoved(
                    middle + Vec2::new(i as f32 * 3.0 - 180.0, 0.0),
                )]
            });
            rig.step("zoom in", 200, |_| vec![Event::Zoom(1.03)]);
            rig.step("zoom out", 200, |_| vec![Event::Zoom(1.0 / 1.03)]);
            rig.look(1.0);
            rig.step("pan at 100%", 200, |i| {
                vec![wheel(Vec2::new(0.0, if i < 100 { -40.0 } else { 40.0 }))]
            });
            rig.look(3.5);
            rig.step("pan at 350%", 200, |i| {
                vec![wheel(Vec2::new(0.0, if i < 100 { -40.0 } else { 40.0 }))]
            });
        }
        "drag" => {
            rig.open(sql);
            for (name, zoom) in [("whole diagram", 0.0), ("100%", 1.0)] {
                let table = rig.look(1.0);
                if zoom == 0.0 {
                    rig.fit();
                }
                let rect = rig.app.doc.table_rect(table).unwrap();
                let at = rig.app.camera.to_screen(rect.center_top(), rig.view()) + Vec2::Y;
                rig.frame(vec![Event::PointerMoved(at)]);
                rig.frame(vec![button(at, true)]);
                rig.step(&format!("drag a table, {name}"), 120, |i| {
                    vec![Event::PointerMoved(at + Vec2::splat(i as f32))]
                });
                let end = at + Vec2::splat(119.0);
                rig.step(&format!("let go, {name}"), 2, |i| {
                    if i == 0 {
                        vec![button(end, false)]
                    } else {
                        Vec::new()
                    }
                });
                assert!(rig.app.doc.placement.moved() > 0, "nothing was dragged");
                rig.app.canvas.unpin();
            }
        }
        "type" => {
            rig.open(sql);
            let at = Pos2::new(120.0, 120.0);
            rig.frame(vec![Event::PointerMoved(at)]);
            rig.frame(vec![button(at, true)]);
            rig.frame(vec![button(at, false)]);
            let before = rig.app.doc.sql.len();
            rig.step("a letter per frame", 40, |_| {
                vec![Event::Text("x".to_owned())]
            });
            assert_eq!(rig.app.doc.sql.len(), before + 40, "the pane took no text");
            rig.step("pause after typing", 60, |_| Vec::new());
            rig.step("caret only", 60, |_| Vec::new());
            rig.step("move the caret", 40, |_| {
                vec![key(Key::ArrowDown, Modifiers::NONE)]
            });
            rig.step("undo", 1, |_| vec![key(Key::Z, command)]);
            rig.step("redo", 1, |_| {
                vec![key(Key::Z, command.plus(Modifiers::SHIFT))]
            });
            for _ in 0..40 {
                rig.frame(vec![Event::Text("word ".to_owned())]);
                for _ in 0..3 {
                    rig.now += 0.6;
                    rig.frame(Vec::new());
                }
            }
            rig.step("after 40 words with a pause after each", 10, |_| Vec::new());
        }
        "paste" => {
            // The sample is on screen, and somebody replaces it with their own.
            let at = Pos2::new(120.0, 120.0);
            rig.frame(vec![Event::PointerMoved(at)]);
            rig.frame(vec![button(at, true)]);
            rig.frame(vec![button(at, false)]);
            rig.frame(vec![key(Key::A, command)]);
            rig.step("replace all", 1, |_| vec![Event::Paste(sql.clone())]);
            rig.step("pause after it", 60, |_| Vec::new());
            assert_eq!(rig.app.doc.sql, sql);
            let bounds = rig.app.doc.bounds();
            println!("paste: {:.0} x {:.0}", bounds.width(), bounds.height());
        }
        "find" => {
            rig.open(sql);
            rig.step("open", 1, |_| vec![key(Key::F, command)]);
            rig.step("empty", 60, |_| Vec::new());
            rig.step("type a column", 60, |i| match i {
                0..12 => vec![Event::Text("column_name_"[i..=i].to_owned())],
                _ => Vec::new(),
            });
            rig.step("type nothing", 60, |i| match i {
                0..6 => vec![Event::Text("z".to_owned())],
                _ => Vec::new(),
            });
        }
        "edit" => {
            rig.open(sql);
            rig.look(1.0);
            let ctx = rig.ctx.clone();
            rig.once("add a column", |r| r.app.add_column(&ctx, 0));
            rig.step("field open on a name", 30, |_| Vec::new());
            rig.app
                .inline
                .open(&rig.app.doc.schema, 0, draft_view::Hit::ColumnType(1));
            rig.step("field open on a type", 30, |_| Vec::new());
            rig.app.inline.close();
            let name = rig.app.doc.schema.tables[0].name.clone();
            rig.once("rename a table", |r| {
                let edit = draft_model::rename_table(&r.app.doc.schema, &name, "renamed").unwrap();
                assert!(r.app.splice(&ctx, &edit));
            });
            rig.step("frame after it", 1, |_| Vec::new());
            rig.once("rename a column", |r| {
                let edit = draft_model::rename_column(&r.app.doc.schema, "renamed", "id", "key_id");
                assert!(r.app.splice(&ctx, &edit.unwrap()));
            });
            rig.settle();
            for (name, vertical, gap) in [
                ("arrange", false, Gap::Comfortable),
                ("arrange, vertical", true, Gap::Comfortable),
                ("arrange, spacious", false, Gap::Spacious),
            ] {
                rig.app.settings.direction = if vertical {
                    Dir::Vertical
                } else {
                    Dir::Horizontal
                };
                rig.app.settings.spacing = gap;
                let options = rig.app.settings.options();
                rig.once(name, |r| r.app.arrange(options));
            }
            rig.step("frame after it", 1, |_| Vec::new());
            rig.app.editor.invalidate();
            rig.app.touch();
            rig.step("theme", 1, |_| Vec::new());
        }
        "notes" => {
            rig.open(sql);
            let bounds = rig.app.doc.bounds();
            for i in 0..200 {
                let at =
                    bounds.lerp_inside(Vec2::new((i % 20) as f32 / 20.0, (i / 20) as f32 / 10.0));
                let kind = if i % 4 == 0 { Kind::Group } else { Kind::Note };
                let note = rig.app.doc.annotations.add(kind, at);
                *rig.app.doc.annotations.text_mut(note).unwrap() =
                    "ask finance about this one, it is denormalised on purpose. ".repeat(20);
            }
            rig.fit();
            rig.step("200 notes, whole diagram", 60, |_| Vec::new());
            rig.look(1.0);
            rig.step("200 notes, 100%", 60, |_| Vec::new());
            rig.app.note_edit = Some(1);
            rig.settle();
            rig.step("type in a note", 60, |_| vec![Event::Text("x".to_owned())]);
        }
        "export" => {
            rig.open(sql);
            let ctx = rig.ctx.clone();
            rig.once("svg", |r| {
                let (shapes, size) = r.app.export_shapes(&ctx, 1.0);
                draft_export::svg(&shapes, size, egui::Color32::BLACK, EXPORT_PAD).len()
            });
            for (name, webp) in [("png", false), ("webp", true)] {
                // 2x, or the most that 64 megapixels and a WebP's side allow.
                let whole = rig.app.doc.bounds().size() + Vec2::splat(EXPORT_PAD * 2.0);
                let fits = (64e6 / (whole.x * whole.y)).sqrt() * 0.999;
                let scale = fits.min(16_000.0 / whole.max_elem()).min(2.0);
                println!("{name}: scale {scale}");
                let out = rig.once(name, |r| {
                    let (shapes, size) = r.app.export_shapes(&ctx, scale);
                    ctx.fonts_mut(|fonts| {
                        let make = if webp {
                            draft_export::webp
                        } else {
                            draft_export::png
                        };
                        make(
                            &shapes,
                            size,
                            egui::Color32::BLACK,
                            EXPORT_PAD * scale,
                            fonts,
                        )
                    })
                });
                println!("{name}: {:?}", out.map(|b| b.len()));
            }
            rig.step("frame after it", 5, |_| Vec::new());
        }
        "project" => {
            rig.open(sql);
            let json = rig.once("save", |r| r.app.project().to_json());
            println!("project: {} bytes", json.len());
            let link = rig.once("copy link", |_| share::encode(&json));
            println!("link: {} bytes", link.len());
            rig.once("read a link", |_| share::decode(&link).map(|t| t.len()));
            let ctx = rig.ctx.clone();
            rig.once("open", |r| r.app.open(&ctx, "p.json".into(), json));
            rig.step("frame after it", 1, |_| Vec::new());
            rig.once("autosave", |r| {
                let mut kept = Kept::default();
                eframe::App::save(&mut r.app, &mut kept);
                kept.0
            });
        }
        "long" => {
            for round in 0..5 {
                rig.step(&format!("open 20 files, round {round}"), 20, |_| Vec::new());
                for _ in 0..20 {
                    rig.open(sql.clone());
                }
            }
            let ctx = rig.ctx.clone();
            for round in 0..5 {
                rig.once(&format!("100 edits, round {round}"), |r| {
                    for i in 0..100 {
                        let edit = draft_model::rename_column(
                            &r.app.doc.schema,
                            "table_1",
                            &r.app.doc.schema.table("table_1").unwrap().columns[0].name,
                            &format!("id_{round}_{i}"),
                        );
                        r.app.splice(&ctx, &edit.unwrap());
                        r.frame(Vec::new());
                    }
                });
            }
            for round in 0..5 {
                rig.once(&format!("20 theme changes, round {round}"), |r| {
                    for _ in 0..20 {
                        r.app.editor.invalidate();
                        r.app.touch();
                        r.frame(Vec::new());
                    }
                });
            }
        }
        _ => panic!("no such stage: {stage}"),
    }
}

/// The stages under the application, one at a time.
fn core(rig: &mut Rig, sql: &str) {
    println!("core: {} bytes", sql.len());
    let schema = rig.once("parse", |_| draft_ddl::parse(sql));
    println!(
        "core: {} tables, {} relations",
        schema.tables.len(),
        schema.relations.len()
    );
    rig.once("detect", |_| draft_ddl::detect(sql));
    rig.once("highlight", |_| draft_ddl::highlight(sql).len());
    let ctx = rig.ctx.clone();
    let styles = TextStyles::default();
    let sizes = rig.once("measure", |_| {
        ctx.fonts_mut(|f| draft_view::measure(&schema, f, &styles))
    });
    for (name, direction) in [
        ("layout", Direction::Horizontal),
        ("layout, vertical", Direction::Vertical),
    ] {
        let options = Options {
            direction,
            ..Default::default()
        };
        rig.once(name, |_| draft_layout::layout(&schema, &sizes, &options));
    }
    rig.once("mirror", |_| {
        mirror::html(&Document::new("stress.sql", sql)).len()
    });
}

#[derive(Default)]
struct Kept(usize);

impl eframe::Storage for Kept {
    fn get_string(&self, _: &str) -> Option<String> {
        None
    }
    fn set_string(&mut self, _: &str, value: String) {
        self.0 = value.len();
    }
    fn remove_string(&mut self, _: &str) {}
    fn flush(&mut self) {}
}
