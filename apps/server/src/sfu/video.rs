use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::Sid;
use super::forward::LOUDEST;

/// Nominal rates of the simulcast layers, in bits a second.
pub(super) const LOW_BPS: u64 = 150_000;
pub(super) const MID_BPS: u64 = 500_000;
pub(super) const HIGH_BPS: u64 = 1_500_000;
/// What one forwarded audio track is counted at against a subscriber's estimate.
pub(super) const AUDIO_BPS: u64 = 40_000;
/// A forwarded layer steps down only once its share falls below this many quarters of its rate.
const HOLD_QUARTERS: u64 = 3;
/// An encoding that sent nothing for this long is not offered.
const ENCODING_LIVE: Duration = Duration::from_secs(1);
/// A camera that sent nothing for this long drops out of last-N.
const CAMERA_LIVE: Duration = Duration::from_secs(2);
/// A publisher's keyframe of one encoding is asked for at most this often.
const ASK_EVERY: Duration = Duration::from_millis(500);
const RANK_EVERY: Duration = Duration::from_millis(200);
/// An audio frame at least this loud (RFC 6464 dBov) counts as speaking.
pub(super) const SPOKE_LEVEL: i8 = -50;
/// Most `want` entries of one `layers` frame.
pub(super) const WANT_MAX: usize = 256;

/// A simulcast layer, low to high, by its rid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Layer {
    L,
    M,
    H,
}

impl Layer {
    pub(super) const ALL: [Layer; 3] = [Layer::L, Layer::M, Layer::H];

    pub(super) fn of(rid: &str) -> Option<Layer> {
        match rid {
            "l" => Some(Layer::L),
            "m" => Some(Layer::M),
            "h" => Some(Layer::H),
            _ => None,
        }
    }

    pub(super) fn rid(self) -> &'static str {
        match self {
            Layer::L => "l",
            Layer::M => "m",
            Layer::H => "h",
        }
    }

    pub(super) fn bps(self) -> u64 {
        match self {
            Layer::L => LOW_BPS,
            Layer::M => MID_BPS,
            Layer::H => HIGH_BPS,
        }
    }
}

/// One encoding of a publisher's video track: its only one, or a simulcast layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Enc {
    Only,
    Layer(Layer),
}

impl Enc {
    /// The encoding of a frame with `rid`; an unknown rid has none.
    pub(super) fn of(rid: Option<&str>) -> Option<Enc> {
        match rid {
            None => Some(Enc::Only),
            Some(rid) => Layer::of(rid).map(Enc::Layer),
        }
    }

    pub(super) fn rid(self) -> Option<&'static str> {
        match self {
            Enc::Only => None,
            Enc::Layer(l) => Some(l.rid()),
        }
    }

    fn index(self) -> usize {
        match self {
            Enc::Only => 0,
            Enc::Layer(Layer::L) => 1,
            Enc::Layer(Layer::M) => 2,
            Enc::Layer(Layer::H) => 3,
        }
    }
}

/// What a publisher's video track is: the first video m-line is its camera, later ones screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Role {
    Camera,
    Screen,
}

/// The most a subscriber wants of one video track; a screen has one quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wish {
    Off,
    Up(Layer),
}

impl Wish {
    fn of(q: &str) -> Option<Wish> {
        match q {
            "off" => Some(Wish::Off),
            q => Layer::of(q).map(Wish::Up),
        }
    }
}

/// A `layers` frame, read field by field: `None` keeps what a malformed field would have set.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layers {
    pub(super) last: Option<Option<usize>>,
    pub(super) rest: Option<Wish>,
    pub(super) want: Option<Vec<((Sid, Role), Wish)>>,
}

impl Layers {
    /// Reads `last`, `rest` and `want` of a `layers` frame. An absent or null `last` is no
    /// limit, an absent `rest` is the best quality, and an entry without `screen` is a camera's.
    pub(crate) fn parse(
        last: Option<&Value>,
        rest: Option<&Value>,
        want: Option<&Value>,
    ) -> Layers {
        let last = match last {
            None => Some(None),
            Some(v) => v
                .as_u64()
                .map(|n| Some(usize::try_from(n).unwrap_or(usize::MAX))),
        };
        let rest = match rest {
            None => Some(Wish::Up(Layer::H)),
            Some(v) => v.as_str().and_then(Wish::of),
        };
        let want = match want {
            None => Some(Vec::new()),
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .take(WANT_MAX)
                    .filter_map(|item| {
                        let sid = item.get("sid")?.as_u64()?;
                        let wish = Wish::of(item.get("q")?.as_str()?)?;
                        let role = match item.get("screen") {
                            None => Role::Camera,
                            Some(screen) => match screen.as_bool()? {
                                true => Role::Screen,
                                false => Role::Camera,
                            },
                        };
                        Some(((sid, role), wish))
                    })
                    .collect(),
            ),
            Some(_) => None,
        };
        Layers { last, rest, want }
    }
}

/// What a subscriber asked for: cameras of at most `last` recent speakers, a cap per video
/// track, and the cap of every track it named none for.
#[derive(Debug)]
pub(super) struct Asks {
    pub last: Option<usize>,
    rest: Wish,
    want: HashMap<(Sid, Role), Wish>,
}

impl Default for Asks {
    fn default() -> Asks {
        Asks {
            last: None,
            rest: Wish::Up(Layer::H),
            want: HashMap::new(),
        }
    }
}

impl Asks {
    pub fn selected_only(&mut self) {
        self.rest = Wish::Off;
    }

    pub(super) fn apply(&mut self, layers: Layers) {
        let Layers { last, rest, want } = layers;
        if let Some(last) = last {
            self.last = last;
        }
        if let Some(rest) = rest {
            self.rest = rest;
        }
        if let Some(want) = want {
            self.want = want.into_iter().collect();
        }
    }

    pub(super) fn wish(&self, publisher: Sid, role: Role) -> Wish {
        self.want
            .get(&(publisher, role))
            .copied()
            .unwrap_or(self.rest)
    }
}

/// The encodings of a track that are sending now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Live([bool; 4]);

impl Live {
    #[cfg(test)]
    pub(super) fn of(encs: &[Enc]) -> Live {
        let mut live = Live::default();
        for e in encs {
            live.0[e.index()] = true;
        }
        live
    }

    fn layers(self) -> impl Iterator<Item = Layer> {
        Layer::ALL
            .into_iter()
            .filter(move |l| self.0[Enc::Layer(*l).index()])
    }
}

/// When each encoding of a publisher's video track last sent, and when a keyframe of it was
/// last asked for.
#[derive(Debug, Default)]
pub(super) struct Source {
    seen: [Option<Instant>; 4],
    asked: [Option<Instant>; 4],
    cut: [bool; 4],
}

impl Source {
    /// Notes a frame of `enc`; says whether it is the track's first.
    pub(super) fn note(&mut self, enc: Enc, now: Instant) -> bool {
        let first = self.seen.iter().all(Option::is_none);
        self.seen[enc.index()] = Some(now);
        first
    }

    pub(super) fn started(&self) -> bool {
        self.seen.iter().any(Option::is_some)
    }

    pub(super) fn live(&self, now: Instant) -> Live {
        Live(
            self.seen
                .map(|at| at.is_some_and(|at| now.saturating_duration_since(at) < ENCODING_LIVE)),
        )
    }

    /// Notes that a frame of `enc` went nowhere: the ones after it can't be decoded until its
    /// next keyframe.
    pub(super) fn cut(&mut self, enc: Enc) {
        self.cut[enc.index()] = true;
    }

    /// Whether this frame of `enc` can be decoded by someone who got the ones before it: not
    /// from a gap (a frame that went nowhere, or lost packets) until the next keyframe.
    pub(super) fn whole(&mut self, enc: Enc, keyframe: bool, contiguous: bool) -> bool {
        let cut = &mut self.cut[enc.index()];
        *cut = !keyframe && (*cut || !contiguous);
        !*cut
    }

    /// Whether a keyframe of `enc` may be asked for now; asking is then noted.
    pub(super) fn may_ask(&mut self, enc: Enc, now: Instant) -> bool {
        let asked = &mut self.asked[enc.index()];
        if asked.is_some_and(|at| now.saturating_duration_since(at) < ASK_EVERY) {
            return false;
        }
        *asked = Some(now);
        true
    }
}

/// The encoding a subscriber should get of one track: none for a track it doesn't want or a
/// camera that isn't among its last-N, the only encoding of a single-encoding track, else the
/// highest live layer within its wish and its `share` of bandwidth (the low layer before any
/// estimate, and at least the lowest live layer).
pub(super) fn choose(
    role: Role,
    wish: Wish,
    in_last: bool,
    share: Option<u64>,
    live: Live,
    current: Option<Enc>,
) -> Option<Enc> {
    let cap = match (role, wish) {
        (Role::Camera | Role::Screen, Wish::Off) => return None,
        (Role::Screen, Wish::Up(_)) => Layer::H,
        (Role::Camera, Wish::Up(_)) if !in_last => return None,
        (Role::Camera, Wish::Up(cap)) => cap,
    };
    if live.0[Enc::Only.index()] {
        return Some(Enc::Only);
    }
    let top = cap.min(share.map_or(Layer::L, |s| afford(s, current)));
    live.layers()
        .filter(|l| *l <= top)
        .max()
        .or_else(|| live.layers().min())
        .map(Enc::Layer)
}

fn afford(share: u64, current: Option<Enc>) -> Layer {
    let fits = Layer::ALL
        .into_iter()
        .filter(|l| l.bps() <= share)
        .max()
        .unwrap_or(Layer::L);
    match current {
        Some(Enc::Layer(c)) if c > fits && share * 4 >= c.bps() * HOLD_QUARTERS => c,
        Some(Enc::Layer(_) | Enc::Only) | None => fits,
    }
}

/// What each camera a subscriber gets may use of its `estimate`, after its audio and screens.
pub(super) fn share(
    estimate: Option<u64>,
    audio: usize,
    screens: usize,
    cameras: usize,
) -> Option<u64> {
    let estimate = estimate?;
    let first = audio.min(LOUDEST) as u64 * AUDIO_BPS + screens as u64 * HIGH_BPS;
    Some(estimate.saturating_sub(first) / cameras.max(1) as u64)
}

/// What a subscriber gets of one track: the encoding it forwards, started and switched only at
/// a keyframe of the new one, with RTP time kept continuous across switches.
#[derive(Debug, Default)]
pub(super) struct Pick {
    current: Option<Enc>,
    shift: u64,
    last: Option<(u64, Instant)>,
}

/// What to do with one frame for one subscriber.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Step {
    /// The RTP time to forward it at, when it goes out.
    pub out: Option<u64>,
    pub switched: bool,
    /// The encoding whose keyframe the switch waits for.
    pub ask: Option<Enc>,
}

impl Pick {
    pub(super) fn current(&self) -> Option<Enc> {
        self.current
    }

    /// Takes a frame of `enc` at RTP `time` (`hz` ticks a second) while `want` is the encoding to
    /// forward. A frame that is not `whole` ends the encoding it belongs to, until a keyframe.
    pub(super) fn frame(
        &mut self,
        (enc, keyframe, whole): (Enc, bool, bool),
        want: Option<Enc>,
        (time, hz): (u64, u64),
        now: Instant,
    ) -> Step {
        let mut step = Step {
            out: None,
            switched: false,
            ask: None,
        };
        if !whole && self.current == Some(enc) {
            self.current = None;
        }
        match want {
            None => self.current = None,
            Some(w) if self.current == Some(w) => {
                if enc == w {
                    step.out = Some(self.out(time, now));
                }
            }
            Some(w) if enc == w && keyframe => {
                self.shift = match self.last {
                    Some((out, at)) => {
                        let gap =
                            now.saturating_duration_since(at).as_micros() as u64 * hz / 1_000_000;
                        (out + gap.max(1)).wrapping_sub(time)
                    }
                    None => 0,
                };
                self.current = Some(w);
                step.switched = true;
                step.out = Some(self.out(time, now));
            }
            Some(w) => {
                if Some(enc) == self.current {
                    step.out = Some(self.out(time, now));
                }
                step.ask = Some(w);
            }
        }
        step
    }

    fn out(&mut self, time: u64, now: Instant) -> u64 {
        let out = time.wrapping_add(self.shift);
        self.last = Some((out, now));
        out
    }
}

/// Who spoke last in one call, by the RFC 6464 level of their audio, for last-N.
#[derive(Debug, Default)]
pub(super) struct Recency {
    spoke: HashMap<Sid, Instant>,
    cameras: HashMap<Sid, Instant>,
    pos: HashMap<Sid, usize>,
    ranked: Option<Instant>,
}

impl Recency {
    /// Notes an audio frame of `sid` at `level` (a frame without one counts as speaking).
    pub(super) fn heard(&mut self, sid: Sid, level: Option<i8>, now: Instant) {
        if level.is_none_or(|l| l >= SPOKE_LEVEL) {
            self.spoke.insert(sid, now);
        }
    }

    /// Notes a camera frame of `sid`.
    pub(super) fn camera(&mut self, sid: Sid, now: Instant) {
        if self
            .cameras
            .insert(sid, now)
            .is_none_or(|at| now.saturating_duration_since(at) >= CAMERA_LIVE)
        {
            self.ranked = None;
        }
    }

    pub(super) fn camera_live(&self, sid: Sid, now: Instant) -> bool {
        self.cameras
            .get(&sid)
            .is_some_and(|at| now.saturating_duration_since(*at) < CAMERA_LIVE)
    }

    /// Ranks the live cameras of `joined` (in join order) again, when the last ranking is old.
    pub(super) fn rank(&mut self, joined: &[Sid], now: Instant) {
        if self
            .ranked
            .is_some_and(|at| now.saturating_duration_since(at) < RANK_EVERY)
        {
            return;
        }
        let order = order(joined, &self.spoke, |sid| self.camera_live(sid, now));
        self.pos = order.into_iter().enumerate().map(|(i, s)| (s, i)).collect();
        self.ranked = Some(now);
    }

    /// Whether `publisher`'s camera is among the `last` most recent speakers for `me`.
    pub(super) fn within(&self, last: Option<usize>, me: Sid, publisher: Sid) -> bool {
        let Some(last) = last else {
            return true;
        };
        let Some(at) = self.pos.get(&publisher) else {
            return false;
        };
        let ahead = self.pos.get(&me).is_some_and(|m| m < at);
        at - usize::from(ahead) < last
    }

    pub(super) fn forget(&mut self, sid: Sid) {
        self.spoke.remove(&sid);
        self.cameras.remove(&sid);
        self.pos.remove(&sid);
        self.ranked = None;
    }
}

/// The publishers of `joined` (in join order) whose camera is `live`, most recent speaker first;
/// ties, and those who never spoke, keep join order.
pub(super) fn order(
    joined: &[Sid],
    spoke: &HashMap<Sid, Instant>,
    live: impl Fn(Sid) -> bool,
) -> Vec<Sid> {
    let mut order: Vec<Sid> = joined.iter().copied().filter(|s| live(*s)).collect();
    order.sort_by_key(|s| std::cmp::Reverse(spoke.get(s).copied()));
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ALL: [Enc; 3] = [
        Enc::Layer(Layer::L),
        Enc::Layer(Layer::M),
        Enc::Layer(Layer::H),
    ];
    const L: Enc = Enc::Layer(Layer::L);
    const M: Enc = Enc::Layer(Layer::M);
    const H: Enc = Enc::Layer(Layer::H);

    fn cam(share: Option<u64>, current: Option<Enc>) -> Option<Enc> {
        choose(
            Role::Camera,
            Wish::Up(Layer::H),
            true,
            share,
            Live::of(&ALL),
            current,
        )
    }

    #[test]
    fn the_layer_follows_the_share() {
        assert_eq!(
            cam(None, None),
            Some(L),
            "the low layer before any estimate"
        );
        assert_eq!(
            cam(Some(100_000), None),
            Some(L),
            "never less than the low layer"
        );
        assert_eq!(cam(Some(MID_BPS), None), Some(M));
        assert_eq!(cam(Some(HIGH_BPS * 2), None), Some(H));
        assert_eq!(
            cam(Some(HIGH_BPS - 1), Some(H)),
            Some(H),
            "a small dip holds"
        );
        assert_eq!(cam(Some(HIGH_BPS / 2), Some(H)), Some(M));
    }

    #[test]
    fn the_wish_last_n_and_live_layers_cap_it() {
        let rich = Some(HIGH_BPS * 4);
        let with = |wish, in_last, live: &[Enc]| {
            choose(Role::Camera, wish, in_last, rich, Live::of(live), None)
        };
        assert_eq!(with(Wish::Up(Layer::M), true, &ALL), Some(M));
        assert_eq!(with(Wish::Off, true, &ALL), None);
        assert_eq!(with(Wish::Up(Layer::H), false, &ALL), None);
        assert_eq!(with(Wish::Up(Layer::H), true, &[L, M]), Some(M));
        assert_eq!(with(Wish::Up(Layer::L), true, &[M, H]), Some(M));
        assert_eq!(
            with(Wish::Up(Layer::L), true, &[Enc::Only]),
            Some(Enc::Only)
        );
        let screen = |wish, in_last| {
            choose(
                Role::Screen,
                wish,
                in_last,
                Some(0),
                Live::of(&[Enc::Only]),
                None,
            )
        };
        assert_eq!(
            screen(Wish::Up(Layer::L), false),
            Some(Enc::Only),
            "a wanted screen goes out whoever spoke"
        );
        assert_eq!(screen(Wish::Off, true), None);
    }

    #[test]
    fn the_share_puts_audio_and_screens_first() {
        assert_eq!(share(None, 1, 0, 1), None);
        assert_eq!(share(Some(1_000_000), 2, 0, 2), Some(460_000));
        assert_eq!(
            share(Some(1_000_000), 9, 0, 0),
            Some(1_000_000 - 4 * AUDIO_BPS)
        );
        assert_eq!(share(Some(1_000_000), 0, 1, 1), Some(0));
    }

    #[test]
    fn a_switch_waits_for_a_keyframe_of_the_new_layer() {
        let now = tokio::time::Instant::now().into_std();
        let mut p = Pick::default();
        let step = p.frame((L, false, true), Some(L), (0, 90_000), now);
        assert_eq!(
            (step.out, step.ask),
            (None, Some(L)),
            "nothing before a keyframe"
        );
        let step = p.frame((L, true, true), Some(L), (1000, 90_000), now);
        assert_eq!(step.out, Some(1000));
        assert!(step.switched);
        let step = p.frame((H, false, true), Some(H), (50_000, 90_000), now);
        assert_eq!((step.out, step.ask), (None, Some(H)));
        let step = p.frame((L, false, true), Some(H), (4000, 90_000), now);
        assert_eq!(
            (step.out, step.ask),
            (Some(4000), Some(H)),
            "the old layer goes on"
        );
        let later = now + Duration::from_millis(10);
        let step = p.frame((H, true, true), Some(H), (50_000, 90_000), later);
        assert_eq!(step.out, Some(4900), "RTP time stays continuous");
        assert!(step.switched);
        let next = p.frame((H, false, true), Some(H), (53_000, 90_000), later);
        assert_eq!(next.out, Some(7900));
        let old = p.frame((L, false, true), Some(H), (7000, 90_000), later);
        assert_eq!(old.out, None);
        let off = p.frame((H, true, true), None, (56_000, 90_000), later);
        assert_eq!(off.out, None);
        assert_eq!(p.current(), None);
    }

    #[test]
    fn a_gap_holds_the_layer_back_until_its_next_keyframe() {
        let now = tokio::time::Instant::now().into_std();
        let mut s = Source::default();
        assert!(s.whole(L, true, true));
        assert!(s.whole(L, false, true));
        assert!(!s.whole(L, false, false), "packets were lost");
        assert!(!s.whole(L, false, true), "still after the gap");
        assert!(s.whole(H, false, true), "each encoding on its own");
        assert!(s.whole(L, true, false), "a keyframe mends it");
        s.cut(L);
        assert!(!s.whole(L, false, true), "a frame went nowhere");
        assert!(s.whole(L, true, true));

        let mut p = Pick::default();
        assert!(p.frame((L, true, true), Some(L), (0, 90_000), now).switched);
        let after_gap = p.frame((L, false, false), Some(L), (3000, 90_000), now);
        assert_eq!((after_gap.out, after_gap.ask), (None, Some(L)));
        let still = p.frame((L, false, false), Some(L), (6000, 90_000), now);
        assert_eq!((still.out, still.ask), (None, Some(L)));
        let mended = p.frame((L, true, true), Some(L), (9000, 90_000), now);
        assert!(mended.switched && mended.out.is_some());
        let other = p.frame((H, false, false), Some(L), (9000, 90_000), now);
        assert_eq!(other.out, None);
        assert_eq!(
            p.current(),
            Some(L),
            "another encoding's gap changes nothing"
        );
    }

    #[test]
    fn keyframes_are_asked_for_at_most_every_interval() {
        let now = tokio::time::Instant::now().into_std();
        let mut s = Source::default();
        assert!(!s.started());
        assert!(s.note(H, now));
        assert!(!s.note(L, now));
        assert_eq!(s.live(now), Live::of(&[L, H]));
        assert_eq!(s.live(now + ENCODING_LIVE), Live::default());
        assert!(s.may_ask(H, now));
        assert!(!s.may_ask(H, now + ASK_EVERY / 2));
        assert!(s.may_ask(L, now));
        assert!(s.may_ask(H, now + ASK_EVERY));
    }

    #[test]
    fn last_n_ranks_recent_speakers_then_join_order() {
        let now = tokio::time::Instant::now().into_std();
        let mut r = Recency::default();
        let joined = [1, 2, 3, 4, 5];
        for sid in [1, 2, 3, 4] {
            r.camera(sid, now);
        }
        r.heard(3, Some(-10), now);
        r.heard(1, Some(-90), now);
        r.heard(4, Some(-20), now + Duration::from_millis(5));
        r.rank(&joined, now + Duration::from_millis(5));
        let picked = |me, last| -> Vec<Sid> {
            joined
                .into_iter()
                .filter(|p| *p != me && r.within(last, me, *p))
                .collect()
        };
        assert_eq!(picked(5, Some(2)), [3, 4]);
        assert_eq!(picked(4, Some(2)), [1, 3], "ties keep join order");
        assert_eq!(picked(5, Some(0)), Vec::<Sid>::new());
        assert_eq!(picked(5, None), [1, 2, 3, 4]);
        assert_eq!(picked(5, Some(9)), [1, 2, 3, 4], "only live cameras count");
        let order = order(&joined, &r.spoke, |s| s != 4);
        assert_eq!(order, [3, 1, 2, 5]);
    }

    #[test]
    fn layers_frames_read_field_by_field() {
        let read =
            |frame: Value| Layers::parse(frame.get("last"), frame.get("rest"), frame.get("want"));
        let cam = |asks: &Asks, sid| asks.wish(sid, Role::Camera);
        let mut asks = Asks::default();
        asks.apply(read(json!({ "last": 2, "want": [
            { "sid": 7, "q": "off", "extra": true },
            { "sid": 8, "q": "m" },
            { "sid": "9", "q": "l" },
            { "sid": 10, "q": "best" },
        ] })));
        assert_eq!(asks.last, Some(2));
        assert_eq!(
            (cam(&asks, 7), cam(&asks, 8), cam(&asks, 9), cam(&asks, 10)),
            (
                Wish::Off,
                Wish::Up(Layer::M),
                Wish::Up(Layer::H),
                Wish::Up(Layer::H)
            )
        );
        asks.apply(read(json!({ "last": -1, "want": "all" })));
        assert_eq!(
            (asks.last, cam(&asks, 7)),
            (Some(2), Wish::Off),
            "malformed keeps"
        );
        asks.apply(read(json!({ "unknown": 1 })));
        assert_eq!((asks.last, cam(&asks, 7)), (None, Wish::Up(Layer::H)));
        asks.apply(read(json!({ "rest": "off", "want": [
            { "sid": 7, "q": "m" },
            { "sid": 7, "q": "h", "screen": true },
            { "sid": 8, "q": "l", "screen": false },
            { "sid": 9, "q": "h", "screen": "yes" },
        ] })));
        assert_eq!(
            (cam(&asks, 7), cam(&asks, 8), cam(&asks, 9)),
            (Wish::Up(Layer::M), Wish::Up(Layer::L), Wish::Off),
            "an entry with a malformed field is skipped"
        );
        assert_eq!(asks.wish(7, Role::Screen), Wish::Up(Layer::H));
        assert_eq!(asks.wish(8, Role::Screen), Wish::Off, "the rest");
        asks.apply(read(json!({ "rest": 4, "want": [] })));
        assert_eq!(
            cam(&asks, 7),
            Wish::Off,
            "a malformed rest keeps the last one"
        );
        asks.apply(read(json!({})));
        assert_eq!(asks.wish(8, Role::Screen), Wish::Up(Layer::H));
        let many: Vec<Value> = (0..2 * WANT_MAX)
            .map(|s| json!({ "sid": s, "q": "off" }))
            .collect();
        asks.apply(read(json!({ "want": many })));
        assert_eq!(asks.want.len(), WANT_MAX);
    }
}
