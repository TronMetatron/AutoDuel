//! Road and arena driving screen: runs the [`Battle`] at the driving speed setting and
//! draws the playfield and the HUD (layout of the original, see `drive_hud.rs`).
//!
//! The playfield is the original's 240 x 128 window (screen x 40-279, y 0-127) with the
//! player at screen (160, 64). One world unit is 2 x 2 screen pixels, for scenery and
//! vehicles alike (FIX: the original drew vehicles on a 7/8 "Apple" horizontal scale).
use crate::animation::{turn, walker};
use crate::app::{Cx, Screen, TICK_HZ, Trans};
use crate::assets::ArtSet;
use crate::fb::{col, Frame};
use crate::input::{Input, Key};
use crate::screens::city::{after_death, Arrival, CityScreen};
use crate::screens::hotkeys;
use cardul_sim::combat::motion::{car_frame, step_vector};
use cardul_sim::combat::{pk, shape, Battle, BattleEnd, BattleKind, DriveInput, ENEMY_SLOTS};

#[path = "drive_hud.rs"]
mod hud;

/// Screen position of the player (the camera centre), original layout.
pub const CENTER_X: i32 = 160;
pub const CENTER_Y: i32 = 64;
/// The playfield window (inside the HUD frame lines), original layout.
pub const VIEW_X: i32 = 40;
pub const VIEW_Y: i32 = 2;
pub const VIEW_W: i32 = 240;
pub const VIEW_H: i32 = 126;

/// The playfield window and camera centre of the art in use ([`crate::assets::DriveView`]).
#[derive(Clone, Copy)]
struct View {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    cx: i32,
    cy: i32,
}

impl View {
    fn of(cx: &Cx) -> View {
        match cx.assets.config.drive_view {
            Some(v) => View { x: v.rect[0], y: v.rect[1], w: v.rect[2], h: v.rect[3], cx: v.center[0], cy: v.center[1] },
            None => View { x: VIEW_X, y: VIEW_Y, w: VIEW_W, h: VIEW_H, cx: CENTER_X, cy: CENTER_Y },
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Pose {
    x: i32,
    y: i32,
    heading: u8,
}

/// Only the previous poses are needed, never a prediction or a second simulation.
#[derive(Default)]
struct Motion {
    player: Pose,
    enemies: [Option<Pose>; ENEMY_SLOTS],
    stride: u32,
    progress: f32,
}

impl Motion {
    fn capture(&mut self, b: &Battle) {
        let p = &b.player;
        self.player = Pose { x: p.x, y: p.y, heading: p.heading };
        for (slot, e) in self.enemies.iter_mut().zip(&b.enemies) {
            *slot = e.as_ref().map(|e| Pose { x: e.x, y: e.y, heading: e.heading });
        }
        self.progress = 0.0;
    }

    fn stepped(&mut self, b: &Battle) {
        let p = &b.player;
        // Entering a parked car can relocate the camera by several units at once.
        if b.is_dying() {
            self.progress = 1.0;
        } else if !p.on_foot {
            (self.player.x, self.player.y) = p.frame_origin;
        }
        if p.on_foot && (p.x, p.y) != (self.player.x, self.player.y) {
            self.stride += 1;
        } else {
            self.stride = 0;
        }
    }
}

/// Start driving road `road`, leaving `from_city`.
pub fn road(cx: &mut Cx, road: u8, from_city: u8) -> Box<dyn Screen> {
    let (data, game) = cx.dg();
    let b = Battle::new(game, data, BattleKind::Road { road, from_city });
    Box::new(DriveScreen::new(b))
}

/// Start arena event 0..6 or practice (7). Pushed by the Arena building, which reads
/// `cx.arena_result` when it resumes.
pub fn arena(cx: &mut Cx, event: u8) -> Box<dyn Screen> {
    let (data, game) = cx.dg();
    let b = Battle::new(game, data, BattleKind::Arena { event });
    Box::new(DriveScreen::new(b))
}

pub struct DriveScreen {
    battle: Battle,
    acc: u32,
    paused: bool,
    /// key presses waiting for the next simulation frame (they arrive at 60 Hz)
    pending: DriveInput,
    /// render ticks, for blinking
    ticks: u64,
    motion: Motion,
}

impl DriveScreen {
    pub fn new(battle: Battle) -> DriveScreen {
        let motion = Motion { progress: 1.0, ..Default::default() };
        DriveScreen { battle, acc: 0, paused: false, pending: DriveInput::default(), ticks: 0, motion }
    }
    pub fn battle(&self) -> &Battle {
        &self.battle
    }
    /// Tools/tests: change the running battle.
    pub fn battle_mut(&mut self) -> &mut Battle {
        self.motion.progress = 1.0;
        &mut self.battle
    }

    /// Remember this tick's key presses until the simulation consumes them.
    fn latch_keys(&mut self, inp: &Input) {
        for k in &inp.keys {
            match k {
                Key::Space => self.pending.next_weapon = true,
                Key::Char('g') => self.pending.toggle_foot = true,
                Key::Char('0') => self.pending.select = Some(9),
                Key::Char(c @ '1'..='9') => self.pending.select = Some(*c as u8 - b'1'),
                _ => {}
            }
        }
    }

    fn finish(&mut self, cx: &mut Cx, end: BattleEnd) -> Trans {
        match end {
            BattleEnd::Arrived { city, road, .. } => {
                let g = cx.g();
                g.driver.city = city;
                Trans::Replace(Box::new(CityScreen::arrive(cx, Arrival::Road(road))))
            }
            BattleEnd::Died => after_death(cx),
            BattleEnd::Arena(r) => {
                cx.arena_result = Some(r);
                Trans::Pop
            }
        }
    }
}

impl Screen for DriveScreen {
    fn update(&mut self, cx: &mut Cx, inp: &Input) -> Trans {
        if let Some(t) = hotkeys(cx, inp, false) {
            return t;
        }
        if inp.pressed(Key::Char('p')) || inp.pressed(Key::Esc) {
            self.paused = !self.paused;
            cx.sfx(cardul_sim::Sfx::Click);
        }
        if self.paused {
            return Trans::None;
        }
        self.ticks += 1;
        self.latch_keys(inp);
        self.acc += cx.settings.sim_hz;
        while self.acc >= TICK_HZ {
            self.acc -= TICK_HZ;
            let di = DriveInput {
                dx: inp.held.dx(),
                dy: inp.held.dy(),
                fire: inp.held.fire,
                ..std::mem::take(&mut self.pending)
            };
            let (data, game) = cx.dg();
            self.motion.capture(&self.battle);
            let end = self.battle.step(game, data, &di);
            self.motion.stepped(&self.battle);
            for s in std::mem::take(&mut self.battle.sfx) {
                cx.sfx(s);
            }
            if let Some(end) = end {
                return self.finish(cx, end);
            }
        }
        // Begin moving on the step itself and reach the exact result before the next.
        // Changing speed partway through a step must never send the camera backwards.
        let phase = (self.acc + cx.settings.sim_hz).min(TICK_HZ) as f32 / TICK_HZ as f32;
        self.motion.progress = if cx.assets.art == ArtSet::Enhanced {
            self.motion.progress.max(phase)
        } else {
            1.0
        };
        Trans::None
    }

    fn draw(&self, cx: &Cx, fb: &mut Frame) {
        fb.clear(col::BLACK);
        hud::draw_frame(cx, fb, &self.battle);
        let v = View::of(cx);
        fb.set_clip(v.x, v.y, v.w, v.h);
        draw_playfield(cx, fb, &self.battle, v, &self.motion);
        fb.reset_clip();
        hud::draw_values(cx, fb, &self.battle, self.ticks);
        if self.paused {
            hud::draw_message(cx, fb, "Paused.");
        }
    }
    fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    fn key_clicks(&self) -> bool {
        false
    }
    /// Revs follow the speed bar; on foot, paused or once the battle is over, silence.
    fn engine(&self, cx: &Cx) -> Option<f32> {
        let b = &self.battle;
        let running = cx.game.as_ref().and_then(|g| g.car()).map(|c| c.plant.dp > 0 && c.battery > 0).unwrap_or(false);
        if self.paused || b.player.on_foot || b.is_dying() || !running {
            return None;
        }
        Some(b.player.speed_bar() as f32 / 9.0)
    }
}

/// Scenery, mines and oil, the cars, the walker, clouds and rockets, tracers, fires.
fn draw_playfield(cx: &Cx, fb: &mut Frame, b: &Battle, v: View, motion: &Motion) {
    let a = &cx.assets;
    let p = &b.player;
    let enhanced = a.art == ArtSet::Enhanced;
    let progress = if enhanced { motion.progress } else { 1.0 };
    let scale = fb.scale;
    let center = (v.cx * scale, v.cy * scale);
    let unit = 2 * scale;
    let remaining = |delta: i32| ((delta * unit) as f32 * (1.0 - progress)).round() as i32;
    // One physical-pixel camera transform for all layers, even across tile boundaries.
    let cam_x = p.x * unit - remaining(p.x - motion.player.x);
    let cam_y = p.y * unit - remaining(p.y - motion.player.y);
    let screen = |x: i32, y: i32| (center.0 + x * unit - cam_x, center.1 + y * unit - cam_y);
    let near = |x: i32, y: i32| (x - p.x).abs() < 80 && (y - p.y).abs() < 48;

    let ground = if b.is_arena() { a.ground_arena.as_ref() } else { a.ground_road.as_ref() };
    if let Some(gr) = ground {
        let (tw, th) = (gr.lw().max(1) * scale, gr.lh().max(1) * scale);
        let (sx, sy) = screen(0, 0);
        let x0 = v.x * scale - (v.x * scale - sx).rem_euclid(tw);
        let y0 = v.y * scale - (v.y * scale - sy).rem_euclid(th);
        for y in (y0..(v.y + v.h) * scale).step_by(th as usize) {
            for x in (x0..(v.x + v.w) * scale).step_by(tw as usize) {
                fb.blit_at_px(gr, x, y);
            }
        }
    }
    let view = b.map(&cx.data);
    for o in view.objects_in(p.x - 70, p.y - 40, p.x + 70, p.y + 40) {
        let (sx, sy) = screen(o.x, o.y);
        a.draw_scenery_px(fb, o.shape as usize, sx, sy);
    }
    let objects = || b.pproj.iter().chain(b.eproj.iter()).filter(|pr| near(pr.x, pr.y));
    for pr in objects().filter(|pr| pr.on_ground()) {
        if let Some(s) = pr.shape() {
            let (sx, sy) = screen(pr.x, pr.y);
            a.draw_shape_px(fb, s, sx, sy);
        }
    }

    // Save the displayed wreck positions for the fire layer above the other sprites.
    let mut fires = [None; ENEMY_SLOTS];
    for (i, slot) in b.enemies.iter().enumerate() {
        let Some(e) = slot.as_ref().filter(|e| near(e.x, e.y)) else { continue };
        let (mut x, mut y) = screen(e.x, e.y);
        let mut heading = e.heading as f32;
        if let Some(old) = motion.enemies[i] {
            x -= remaining(e.x - old.x);
            y -= remaining(e.y - old.y);
            heading = turn(old.heading, e.heading, progress);
        }
        if !a.draw_turn(fb, 27 + 8 * e.body as usize, heading, (x, y)) {
            a.draw_shape_px(fb, e.shape(), x, y);
        }
        if e.burning {
            fires[i] = Some((x, y));
        }
    }
    if !p.on_foot || (p.has_car && near(p.car_x, p.car_y)) {
        let pos = if p.on_foot { screen(p.car_x, p.car_y) } else { center };
        let heading = turn(motion.player.heading, p.heading, progress);
        if !a.draw_turn(fb, 0, heading, pos) {
            a.draw_shape_px(fb, car_frame(p.heading), pos.0, pos.1);
        }
    }
    if p.on_foot {
        let s = if enhanced { walker(p.walk_frame as usize, motion.stride) } else { 16 + p.walk_frame as usize };
        a.draw_shape_px(fb, s, center.0, center.1);
    }
    for pr in objects().filter(|pr| !pr.on_ground()) {
        let Some(s) = pr.shape() else { continue };
        let (mut sx, mut sy) = screen(pr.x, pr.y);
        if matches!(pr.kind, pk::RL | pk::HR) {
            // A live rocket has travelled exactly one velocity step since its last pose.
            if !b.is_dying() && pr.age > 0 {
                let (dx, dy) = step_vector(pr.dir, 3);
                sx -= remaining(dx);
                sy -= remaining(dy);
            }
            if a.draw_turn(fb, shape::ROCKET, pr.dir as f32, (sx, sy)) {
                continue;
            }
        }
        a.draw_shape_px(fb, s, sx, sy);
    }
    for t in &b.traces {
        let (sx, sy) = screen(t.x, t.y);
        // Both streaks are authored pointing east, a quarter turn from north.
        if matches!(t.shape, shape::BULLET | shape::SHELL)
            && a.draw_turn(fb, t.shape, t.dir as f32 + 4.0, (sx, sy)) {
            continue;
        }
        a.draw_shape_px(fb, t.shape, sx, sy);
    }
    for (i, pos) in fires.into_iter().enumerate() {
        if let Some((x, y)) = pos {
            let f = (b.frame as usize * 7 + i * 3) % 4;
            a.draw_shape_px(fb, shape::FIRE + f, x, y);
        }
    }
}
