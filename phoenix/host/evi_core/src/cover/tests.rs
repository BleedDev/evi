use super::*;
use serde_json::json;

const WINDOW: Place = ((100, 50), (1200, 800));
const MARKED: u64 = 80;
const OTHER: u64 = 81;
const ROW: Rect = [72, 100, 312, 144];
const NEXT: Rect = [72, 144, 312, 188];
const BUBBLE: Rect = [0, 200, 72, 240];
const BUBBLE_COVER: Rect = [0, 194, 76, 246];
const HEADER: Rect = [312, 0, 940, 48];
/// The chat's column, from its header's left edge
const COLUMN: Rect = [312, 0, 1200, 800];
const PICTURE: Rect = [200, 150, 1000, 650];

fn areas(a: &[Area]) -> Want {
    Want { always: a.iter().copied().collect(), ..Default::default() }
}

/// As a plugin asks for the DMs you marked in it
fn marked(chats: &[u64]) -> Want {
    let channels = chats.iter().map(|&c| c.try_into().unwrap()).collect();
    Asked::of([&Resource::StreamCover { areas: vec![Area::Chat, Area::SidePanel, Area::Entry], channels }].into_iter()).stream
}

fn mark(channel: u64, kind: Kind, rect: Rect) -> Mark {
    Mark { channel, kind, rect, clip: [0, 0, 1200, 800] }
}

fn row(channel: u64, rect: Rect) -> Mark {
    mark(channel, Kind::Row, rect)
}

fn head(channel: u64) -> Mark {
    mark(channel, Kind::Header, HEADER)
}

fn drawn(marks: &[Mark]) -> Listed {
    Listed { marks: marks.to_vec(), scale: 1.0, ..Default::default() }
}

/// In Phoenix's client pixels, on the screen
fn on_screen(r: Rect) -> Rect {
    shifted(r, WINDOW.0)
}

/// A stream of a screen, its cover windows in place
fn cover_of(wanted: Want) -> (Cover, Instant) {
    let mut c = Cover::default();
    c.resting(Some(WINDOW));
    c.want(wanted);
    c.share(Sharing::Screen);
    c.placed = true;
    (c, Instant::now())
}

/// Black on the screen, all of `r`: under the region or a raised curtain
fn black(c: &Cover, r: Rect) -> bool {
    let at = |x, y| c.region.iter().copied().chain(c.curtains.iter().filter(|c| c.up).map(|c| c.rect)).any(|b| inside([x, y, x + 1, y + 1], b));
    let along = |from: i32, to: i32| (from..to).step_by(4).chain([to - 1]);
    along(r[0], r[2]).all(|x| along(r[1], r[3]).all(|y| at(x, y)))
}

/// The frame goes out and everything comes to rest
fn rest(c: &mut Cover) {
    c.presented();
    for _ in 0..8 {
        c.settle(c.shown);
    }
    assert!(!c.unsettled(), "{:?}", c.live);
}

fn show(c: &mut Cover, marks: &[Mark], t: Instant) {
    assert!(!c.listed(drawn(marks), None, t), "never all of Discord");
}

fn hang(c: &mut Cover) {
    let windows = c.curtain_rects().into_iter().zip(1..).collect();
    c.hung(windows);
    c.curtains.iter_mut().for_each(|c| c.black = false);
}

fn up(c: &Cover) -> usize {
    c.curtains.iter().filter(|c| c.up).count()
}

#[test]
fn nothing_is_covered_without_a_stream_or_a_plugin() {
    let mut c = Cover::default();
    assert_eq!(c.show(), Show::Nothing);
    c.want(areas(&[Area::Window]));
    assert_eq!(c.show(), Show::Nothing);
    c.share(Sharing::Unknown);
    assert_eq!(c.show(), Show::Window);
    c.want(areas(&[]));
    assert_eq!(c.show(), Show::Nothing);
}

#[test]
fn single_areas_only_when_the_share_can_have_them() {
    for (sharing, ok) in [(Sharing::Screen, true), (Sharing::OtherWindow, true), (Sharing::DiscordWindow, false), (Sharing::Unknown, false)] {
        for (wanted, ok) in [(vec![Area::Chat], ok), (vec![Area::Chat, Area::Window], false)] {
            let (mut c, t) = (Cover::default(), Instant::now());
            c.resting(Some(WINDOW));
            c.share(sharing);
            c.want(areas(&wanted));
            c.placed = true;
            c.listed(drawn(&[head(OTHER)]), None, t);
            assert_eq!(c.show() == Show::Pieces, ok, "{sharing:?} {wanted:?}");
        }
    }
}

#[test]
fn a_stream_is_all_black_until_a_frame_is_listed_and_the_windows_are_up() {
    let mut c = Cover::default();
    c.resting(Some(WINDOW));
    c.want(marked(&[MARKED]));
    c.share(Sharing::Screen);
    assert_eq!(c.show(), Show::Window, "nothing read");
    c.listed(drawn(&[head(MARKED)]), None, Instant::now());
    assert_eq!(c.show(), Show::Window, "no windows yet");
    assert!(black(&c, on_screen(COLUMN)), "what they have to hold is known already");
    c.placed = true;
    assert_eq!(c.show(), Show::Pieces);
    // A stream started when the chat is on the screen already
    c.share(Sharing::No);
    c.share(Sharing::Screen);
    c.placed = true;
    assert!(black(&c, on_screen(COLUMN)) && c.show() == Show::Pieces);
}

#[test]
fn a_frame_with_nothing_marked_on_it_has_nothing_covered() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    let dms = [row(MARKED, ROW), row(OTHER, NEXT)];
    show(&mut c, &[&dms[..], &[head(MARKED)]].concat(), t);
    rest(&mut c);
    assert!(black(&c, on_screen(COLUMN)) && black(&c, on_screen(ROW)));
    assert!(!black(&c, on_screen(NEXT)), "nobody marked that one");
    // Friends, Nitro, the Shop: the DM list or nothing, and no chat
    for page in [&dms[..], &[]] {
        show(&mut c, &[&dms[..], &[head(MARKED)]].concat(), t);
        show(&mut c, page, t);
        assert!(black(&c, on_screen(COLUMN)), "the chat is still on the screen");
        rest(&mut c);
        assert!(!black(&c, on_screen([600, 400, 610, 410])), "{page:?}");
        assert_eq!(c.show(), Show::Pieces);
    }
    // Another chat
    show(&mut c, &[&dms[..], &[head(OTHER)]].concat(), t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen(ROW)]);
}

#[test]
fn a_marked_dms_call_is_covered_as_its_chat_is() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[mark(OTHER, Kind::Call, HEADER)], t);
    assert!(!black(&c, on_screen(COLUMN)));
    show(&mut c, &[mark(MARKED, Kind::Call, [312, 0, 1200, 400])], t);
    assert!(black(&c, on_screen(COLUMN)), "the call, and the messages under it");
}

#[test]
fn a_viewer_or_a_dialog_over_the_marked_chat_leaves_the_rest_showing() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    let chat = [head(MARKED), row(MARKED, ROW)];
    let viewing = [&chat[..], &[mark(1, Kind::Viewer, PICTURE)]].concat();
    show(&mut c, &chat, t);
    rest(&mut c);
    // A dialog has no box: the chat stays covered and nothing else changes
    show(&mut c, &chat, t);
    assert_eq!(c.region, [on_screen(ROW), on_screen(COLUMN)]);
    show(&mut c, &viewing, t);
    assert!(black(&c, on_screen(PICTURE)), "what's viewed may be from the chat");
    assert!(!black(&c, on_screen([72, 700, 190, 800])) && !black(&c, on_screen([0, 0, 60, 60])), "the DM list and the server bar show");
    rest(&mut c);
    assert_eq!(c.show(), Show::Pieces);
    // Over another chat it's from there
    show(&mut c, &[head(OTHER), mark(1, Kind::Viewer, PICTURE)], t);
    rest(&mut c);
    assert!(c.region.is_empty());
}

#[test]
fn a_row_that_moves_is_black_where_it_is_and_where_its_going_before_that_frame_is_out() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[row(MARKED, ROW), row(OTHER, NEXT)], t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen(ROW)]);
    hang(&mut c);
    let moved = [72, 117, 312, 161];
    show(&mut c, &[row(MARKED, moved), row(OTHER, ROW)], t);
    assert!(black(&c, on_screen(ROW)) && black(&c, on_screen(moved)));
    assert_eq!(c.region, [on_screen(ROW)], "no window is reshaped for it: curtains go up");
    assert!(up(&c) > 0 && up(&c) <= 5, "{}", up(&c));
    assert!(!black(&c, on_screen([72, 300, 312, 700])) && !black(&c, on_screen(COLUMN)), "nothing else of the list or chat");
    c.presented();
    c.settle(c.shown - 1);
    assert!(black(&c, on_screen(ROW)), "the old place, until the new frame is composed");
    // Scrolling on: what's off the screen comes down, what moves stays under curtains
    for step in 1..30 {
        let at = [72, 117 + 17 * step, 312, 161 + 17 * step];
        show(&mut c, &[row(MARKED, at)], t);
        assert!(black(&c, on_screen(at)));
        c.presented();
        c.settle(c.shown.saturating_sub(2));
        assert!(black(&c, on_screen(at)));
        assert!(!black(&c, on_screen([72, at[3] + 40, 312, at[3] + 60])), "nothing ahead of it: {step}");
    }
    let last = [72, 610, 312, 654];
    show(&mut c, &[row(MARKED, last)], t);
    rest(&mut c);
    assert_eq!((c.region.clone(), up(&c)), (vec![on_screen(last)], 0), "exactly the row again");
}

#[test]
fn a_row_that_appears_or_leaves_is_black_all_the_while_its_there() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[row(OTHER, ROW)], t);
    rest(&mut c);
    hang(&mut c);
    show(&mut c, &[row(MARKED, NEXT)], t);
    assert!(black(&c, on_screen(NEXT)), "before its frame");
    rest(&mut c);
    show(&mut c, &[row(OTHER, ROW)], t);
    assert!(black(&c, on_screen(NEXT)), "until the frame without it is composed");
    c.presented();
    c.settle(c.shown - 1);
    assert!(black(&c, on_screen(NEXT)));
    rest(&mut c);
    assert!(!black(&c, on_screen(NEXT)));
}

#[test]
fn without_curtains_the_region_takes_both_places() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[row(MARKED, ROW)], t);
    rest(&mut c);
    show(&mut c, &[row(MARKED, NEXT)], t);
    assert_eq!(c.region, [on_screen(ROW), on_screen(NEXT)]);
    rest(&mut c);
    assert_eq!(c.region, [on_screen(NEXT)]);
}

#[test]
fn a_moved_or_resized_window_stays_covered_where_it_was_and_where_it_goes() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[head(MARKED), row(MARKED, ROW)], t);
    rest(&mut c);
    hang(&mut c);
    let moved = ((600, 300), WINDOW.1);
    c.resting(Some(moved));
    for place in [WINDOW.0, moved.0] {
        assert!(black(&c, shifted(ROW, place)) && black(&c, shifted(COLUMN, place)));
    }
    assert_eq!(c.show(), Show::Pieces, "not all of Discord");
    assert!(!black(&c, on_screen([72, 400, 312, 500])), "the list's rows nobody marked show");
    rest(&mut c);
    assert_eq!(c.region, [shifted(ROW, moved.0), shifted(COLUMN, moved.0)]);
    // Maximised: the chat reaches the new edges before Discord has drawn a frame that size
    let max = ((0, 0), (1920, 1040));
    c.resting(Some(max));
    assert!(black(&c, [312, 0, 1920, 1040]) && black(&c, ROW) && black(&c, shifted(ROW, moved.0)));
    assert_eq!(c.show(), Show::Pieces);
}

#[test]
fn curtains_are_strips_over_the_columns_and_one_over_the_chat() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[head(OTHER), row(OTHER, ROW), mark(MARKED, Kind::Bubble, BUBBLE)], t);
    rest(&mut c);
    hang(&mut c);
    let tooltip = c.tooltip(BUBBLE_COVER);
    let has = |r: Rect| c.curtains.iter().any(|c| c.rect == on_screen(r));
    assert!(has([72, 0, 312, 16]) && has([72, 784, 312, 800]) && has([0, 0, 76, 16]), "the DM list and the server bar");
    assert!(has(COLUMN) && has(tooltip));
    // A marked chat opens: its curtain is up before the frame, and no window is reshaped
    let region = c.region.clone();
    show(&mut c, &[head(MARKED), row(OTHER, ROW), mark(MARKED, Kind::Bubble, BUBBLE)], t);
    assert!(black(&c, on_screen(COLUMN)));
    assert_eq!((c.region.clone(), up(&c)), (region, 1));
    rest(&mut c);
    assert!(black(&c, on_screen(COLUMN)) && up(&c) == 0);
}

#[test]
fn a_bubbles_name_is_covered_while_its_pointed_at() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    let marks = [mark(MARKED, Kind::Bubble, BUBBLE)];
    let at = |mouse, floats: &[Rect]| Listed { mouse, floats: floats.to_vec(), ..drawn(&marks) };
    let name = [80, 204, 300, 236];
    c.listed(at(None, &[]), None, t);
    c.listed(at(Some((30, 220)), &[name, [500, 500, 600, 540]]), None, t);
    assert!(black(&c, on_screen(name)) && black(&c, on_screen(BUBBLE_COVER)));
    assert!(!black(&c, on_screen([500, 500, 600, 540])), "not every panel");
    c.listed(at(None, &[name]), None, t);
    c.presented();
    assert!(black(&c, on_screen(name)), "it may be fading");
    c.redraw(t + LINGER);
    rest(&mut c);
    assert!(!black(&c, on_screen(name)) && black(&c, on_screen(BUBBLE_COVER)));
}

#[test]
fn what_cant_be_read_or_found_is_all_of_discord() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[head(OTHER)], t);
    c.blind = true;
    assert_eq!(c.show(), Show::Window);
    show(&mut c, &[head(OTHER)], t);
    assert_eq!(c.show(), Show::Pieces);
    c.lost = true;
    assert_eq!(c.show(), Show::Window);
}

#[test]
fn whole_columns_wanted_without_channels_go_by_the_same_boxes() {
    let (mut c, t) = cover_of(areas(&[Area::Chat, Area::SidePanel, Area::DmList, Area::ServerBar]));
    show(&mut c, &[head(OTHER), row(OTHER, ROW), row(MARKED, NEXT)], t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen([0, 0, 72, 800]), on_screen([72, 0, 312, 800]), on_screen(COLUMN)]);
    // A server's page with no DM rows and no chat: only the server bar
    show(&mut c, &[], t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen([0, 0, 72, 800])]);
}

#[test]
fn a_window_evi_draws_is_all_of_discord_and_its_cards_only_themselves() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[head(OTHER)], t);
    rest(&mut c);
    assert!(c.draws(Drawn::Window));
    assert_eq!(c.show(), Show::Window);
    c.draws(Drawn::Nothing);
    assert_eq!(c.show(), Show::Window, "until Phoenix's next frame has certainly taken it away");
    c.redraw(Instant::now() + SETTLE);
    assert_eq!(c.show(), Show::Pieces);
    let card = [900, 700, 1190, 790];
    c.draws(Drawn::Cards(vec![card]));
    assert!(black(&c, on_screen(card)) && c.show() == Show::Pieces);
    c.draws(Drawn::Nothing);
    assert!(black(&c, on_screen(card)));
    c.redraw(Instant::now() + SETTLE);
    rest(&mut c);
    assert!(!black(&c, on_screen(card)));
}

#[test]
fn what_evi_draws_is_covered_only_on_a_stream_with_something_private() {
    for drawn in [Drawn::Window, Drawn::Cards(vec![[0, 0, 100, 100]])] {
        let mut c = Cover::default();
        c.draws(drawn);
        assert_eq!(c.show(), Show::Nothing);
    }
}

#[test]
fn a_strip_windows_refuses_is_all_of_discord_and_the_windows_are_made_anew() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[row(OTHER, ROW)], t);
    rest(&mut c);
    // No such windows, so Windows refuses to raise them
    hang(&mut c);
    show(&mut c, &[row(MARKED, NEXT)], t);
    let mut s = State { cover: c, ..State::default() };
    assert!(s.raise_curtains());
    assert_eq!(s.cover.show(), Show::Window);
    assert!(s.remake);
    s.cover.displaced();
    s.cover.resting(Some(WINDOW));
    s.cover.redraw(t);
    s.cover.placed = true;
    assert!(black(&s.cover, on_screen(NEXT)) && s.cover.show() == Show::Pieces, "and back");
}

#[test]
fn old_places_are_held_for_four_compositions_and_70_ms() {
    let t = Instant::now();
    let history = |len: u64| (1..=len).map(|shown| (t, shown)).collect::<VecDeque<_>>();
    assert_eq!(off_screen(&mut history(4), t + Duration::from_millis(17)), None, "4 compositions at 240 Hz");
    assert_eq!(off_screen(&mut history(3), t + HOLD_FOR), None);
    assert_eq!(off_screen(&mut history(4), t + HOLD_FOR), Some(1));
    assert_eq!(off_screen(&mut history(9), t + HOLD_FOR), Some(6));
}

#[test]
fn raised_strips_come_first_when_windows_run_short() {
    let (mut c, t) = cover_of(marked(&[MARKED]));
    show(&mut c, &[head(OTHER), row(OTHER, ROW)], t);
    rest(&mut c);
    hang(&mut c);
    show(&mut c, &[head(MARKED), row(OTHER, ROW)], t);
    let up: Vec<Rect> = c.curtains.iter().filter(|c| c.up).map(|c| c.rect).collect();
    assert_eq!(up, [on_screen(COLUMN)]);
    assert_eq!(c.curtain_rects()[0], on_screen(COLUMN), "though it sorts last");
}

#[test]
fn a_bubble_growing_in_or_half_scrolled_out_is_covered_as_a_whole_one() {
    let (c, _) = cover_of(marked(&[MARKED]));
    assert_eq!(c.around(&mark(MARKED, Kind::Bubble, BUBBLE)), BUBBLE_COVER);
    assert!(inside(BUBBLE_COVER, c.around(&mark(MARKED, Kind::Bubble, [0, 218, 72, 222]))));
}

#[test]
fn only_your_own_streams_count() {
    let (mut s, t) = (Streams::default(), Instant::now());
    let mine = |u: u64| u == 7 || u == 8;
    let key = |k: &str| json!({ "stream_key": k });
    s.heard("STREAM_CREATE", &key("guild:1:2:9"), mine, t);
    assert!(!s.on(mine, t), "someone you watch");
    s.heard("STREAM_CREATE", &key("guild:1:2:7"), mine, t);
    s.heard("STREAM_DELETE", &key("guild:1:2:9"), mine, t);
    assert!(s.on(mine, t + UNCONFIRMED * 9));
    s.heard("STREAM_DELETE", &key("guild:1:2:7"), mine, t);
    assert!(!s.on(mine, t));

    // Left voice in that server, not in another
    s.heard("STREAM_CREATE", &key("guild:1:2:7"), mine, t);
    s.heard("VOICE_STATE_UPDATE", &json!({ "user_id": "7", "guild_id": "5", "channel_id": null }), mine, t);
    s.heard("VOICE_STATE_UPDATE", &json!({ "user_id": "9", "guild_id": "1", "channel_id": null }), mine, t);
    s.heard("VOICE_STATE_UPDATE", &json!({ "user_id": "7", "guild_id": "1", "channel_id": "2", "self_stream": false }), mine, t);
    assert!(s.on(mine, t));
    s.heard("VOICE_STATE_UPDATE", &json!({ "user_id": "7", "guild_id": "1", "channel_id": null }), mine, t);
    assert!(!s.on(mine, t));
    s.heard("STREAM_CREATE", &key("call:2:8"), mine, t);
    s.heard("VOICE_STATE_UPDATE", &json!({ "user_id": "8", "guild_id": null, "channel_id": null }), mine, t);
    assert!(!s.on(mine, t));
}

#[test]
fn a_lost_connection_keeps_the_cover_a_while() {
    let (mut s, t) = (Streams::default(), Instant::now());
    let mine = |u: u64| u == 7;
    let d = json!({ "stream_key": "guild:1:2:7" });
    for lost in [("STREAM_DELETE", json!({ "stream_key": "guild:1:2:7", "unavailable": true })), ("READY", json!({ "user": { "id": "7" } }))] {
        s.heard("STREAM_CREATE", &d, mine, t);
        s.heard(lost.0, &lost.1, mine, t);
        assert!(s.on(mine, t + UNCONFIRMED / 2));
        s.heard("STREAM_SERVER_UPDATE", &d, mine, t + UNCONFIRMED / 2);
        assert!(s.on(mine, t + UNCONFIRMED * 2), "it came back");
        s.heard(lost.0, &lost.1, mine, t);
        assert!(!s.on(mine, t + UNCONFIRMED), "it didn't");
    }
}

#[test]
fn a_start_covers_before_it_is_confirmed() {
    let (mut s, t) = (State::default(), Instant::now());
    s.cover.want(areas(&[Area::Chat]));
    s.start(Sharing::Screen, mine, t);
    assert_eq!((s.cover.sharing, s.cover.show()), (Sharing::Screen, Show::Window));
    s.count_streams(mine, t + UNCONFIRMED);
    assert_eq!((s.cover.sharing, s.source), (Sharing::No, Sharing::No), "refused or cancelled");
    s.event("STREAM_CREATE", &yours(), mine, t + UNCONFIRMED);
    assert_eq!(s.cover.sharing, Sharing::Unknown, "a stream Evi didn't see start");
}

#[test]
fn a_refusal_is_told_at_once() {
    let state = |sharing, covered| CoverState { sharing, covered };
    let areas = state(Sharing::Screen, Covered::Areas);
    let soon = Duration::from_millis(50);
    assert!(!due(areas, areas, TELL_AFTER * 9));
    assert!(!due(areas, state(Sharing::Screen, Covered::Window), soon), "it only moved");
    assert!(due(areas, state(Sharing::Screen, Covered::Window), TELL_AFTER));
    assert!(due(areas, state(Sharing::Screen, Covered::Nothing), soon));
    assert!(due(areas, state(Sharing::No, Covered::Nothing), soon) && due(areas, state(Sharing::DiscordWindow, Covered::Window), soon));
}

fn mine(user: u64) -> bool {
    user == 7
}

fn yours() -> serde_json::Value {
    json!({ "stream_key": "guild:1:2:7" })
}

#[test]
fn a_changed_source_ends_with_its_stream() {
    let (mut s, t) = (State::default(), Instant::now());
    s.start(Sharing::Screen, mine, t);
    s.event("STREAM_CREATE", &yours(), mine, t);
    s.start(Sharing::OtherWindow, mine, t);
    assert_eq!(s.cover.sharing, Sharing::OtherWindow);
    s.event("STREAM_DELETE", &json!({ "stream_key": "guild:1:2:9" }), mine, t);
    assert_eq!(s.cover.sharing, Sharing::OtherWindow, "someone else's");
    s.event("STREAM_DELETE", &yours(), mine, t);
    assert_eq!(s.cover.sharing, Sharing::No, "not 60 s later");
}

#[test]
fn a_stream_of_discords_window_stays_covered_a_while_after_it_shows_a_screen() {
    let (mut s, t) = (State::default(), Instant::now());
    s.start(Sharing::DiscordWindow, mine, t);
    s.event("STREAM_CREATE", &yours(), mine, t);
    s.start(Sharing::Screen, mine, t);
    assert_eq!(s.cover.sharing, Sharing::DiscordWindow, "the old picture may still be going out");
    s.count_streams(mine, t + SWITCHES / 2);
    assert_eq!(s.cover.sharing, Sharing::DiscordWindow);
    s.count_streams(mine, t + SWITCHES);
    assert_eq!(s.cover.sharing, Sharing::Screen);
    s.start(Sharing::DiscordWindow, mine, t);
    assert_eq!(s.cover.sharing, Sharing::DiscordWindow, "and at once the other way");
    s.start(Sharing::Screen, mine, t);
    s.event("STREAM_DELETE", &yours(), mine, t);
    assert_eq!(s.cover.sharing, Sharing::No);
}

#[test]
fn nothing_of_an_older_window_or_an_unread_frame_counts() {
    let _alone = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    with(|s| {
        *s = State::default();
        s.cover = cover_of(areas(&[Area::Chat])).0;
    });
    super::listed(drawn(&[head(MARKED)]));
    assert!(asked() && has_read() && last_drawn().0.len() == 1);
    // (There's no region window here to take it)
    let show = || with(|s| {
        s.cover.placed = true;
        s.cover.show()
    });
    assert_eq!(show(), Show::Pieces);
    // What pages.rs does when it finds another main window
    new_window();
    assert!(!has_read() && last_drawn().0.is_empty());
    assert_eq!(show(), Show::Window, "until a frame of the new one is read");
    with(|s| *s = State::default());
    settle_up(|_| false);
    assert!(!asked());
}

#[test]
fn a_plugin_that_covers_something_says_so_in_its_settings() {
    use crate::plugins::UiItem;
    let text = |a: Asked| a.row().map(|r| match r {
        UiItem::Row { id, text, button: None, .. } if id.starts_with("evi.") => text,
        _ => panic!("not a row of Evi's"),
    });
    assert_eq!(text(Asked::default()), None);
    assert_eq!(text(areas(&[Area::Chat]).into()).as_deref(), Some(effect(false)));
    assert_eq!(text(ever(&[Area::Chat], &[])).as_deref(), Some(effect(true)));
}

#[test]
fn a_quick_restart_keeps_what_it_shows() {
    let (mut s, t) = (State::default(), Instant::now());
    s.start(Sharing::OtherWindow, mine, t);
    s.event("STREAM_CREATE", &yours(), mine, t);
    // The old stream's end arrives after the new one was asked for
    s.start(Sharing::Screen, mine, t);
    s.event("STREAM_DELETE", &yours(), mine, t);
    s.event("STREAM_CREATE", &yours(), mine, t);
    assert_eq!(s.cover.sharing, Sharing::Screen);
}

#[test]
fn a_stream_nobody_can_end_ends_by_itself() {
    let (mut s, t) = (State::default(), Instant::now());
    let nobody = |_: u64| false;
    s.start(Sharing::Screen, mine, t);
    s.event("STREAM_CREATE", &yours(), mine, t);
    // Signed out, or Discord can't be reached
    s.event("LOGOUT", &json!({ "user_id": "7" }), nobody, t);
    s.count_streams(nobody, t + UNCONFIRMED / 2);
    assert_eq!(s.cover.sharing, Sharing::Screen, "it may still be on");
    s.count_streams(mine, t + UNCONFIRMED / 2);
    s.count_streams(nobody, t + UNCONFIRMED);
    assert_eq!(s.cover.sharing, Sharing::Screen, "heard of in between");
    s.count_streams(nobody, t + UNCONFIRMED * 2);
    assert_eq!(s.cover.sharing, Sharing::No);
}

fn wants(of: &[(&str, &[Area])]) -> Option<Wants> {
    Some(of.iter().map(|(id, a)| (id.to_string(), areas(a).into())).collect())
}

fn ever(areas: &[Area], channels: &[u64]) -> Asked {
    Asked::of([&Resource::CaptureCover { areas: areas.to_vec(), channels: channels.iter().map(|&c| c.try_into().unwrap()).collect() }].into_iter())
}

#[test]
fn what_is_covered_in_any_capture_is_there_without_a_stream() {
    let (mut c, t) = cover_of(Want::default());
    c.share(Sharing::No);
    c.want(ever(&[Area::Entry], &[MARKED]));
    assert_eq!((c.needed(), c.show()), (true, Show::Window), "all of Discord until its windows are up");
    c.placed = true;
    show(&mut c, &[row(MARKED, ROW), row(OTHER, NEXT)], t);
    rest(&mut c);
    assert_eq!((c.show(), c.region.clone()), (Show::Pieces, vec![on_screen(ROW)]));
    hang(&mut c);
    show(&mut c, &[row(MARKED, NEXT)], t);
    assert!(black(&c, on_screen(ROW)) && black(&c, on_screen(NEXT)), "as it moves, too");
    rest(&mut c);

    // What's for streams joins it for one, and goes with it
    c.want(Asked { stream: marked(&[OTHER]), ..ever(&[Area::Entry], &[MARKED]) });
    show(&mut c, &[row(MARKED, ROW), row(OTHER, NEXT)], t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen(ROW)]);
    c.share(Sharing::Screen);
    assert_eq!(c.show(), Show::Window);
    c.placed = true;
    show(&mut c, &[row(MARKED, ROW), row(OTHER, NEXT)], t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen(ROW), on_screen(NEXT)]);
    c.share(Sharing::DiscordWindow);
    assert_eq!(c.show(), Show::Window, "its window can't have a single area covered");
    c.share(Sharing::No);
    assert_eq!(c.show(), Show::Window, "never bare in between");
    c.placed = true;
    show(&mut c, &[row(MARKED, ROW), row(OTHER, NEXT)], t);
    rest(&mut c);
    assert_eq!(c.region, [on_screen(ROW)]);

    c.unsure = true;
    assert_eq!(c.show(), Show::Window);
    c.unsure = false;
    c.want(marked(&[OTHER]));
    assert_eq!(c.show(), Show::Nothing);
}

#[test]
fn a_busy_plugin_is_asked_again_and_everything_is_covered_until_then() {
    let (mut s, t) = (State::default(), Instant::now());
    s.gathered(None, t);
    assert_eq!(s.cover.show(), Show::Nothing, "no stream");
    s.start(Sharing::Screen, mine, t);
    assert_eq!(s.cover.show(), Show::Window);
    (s.cover.placed, s.cover.window) = (true, Some(WINDOW));
    s.cover.listed = Some(drawn(&[]));
    assert_eq!(s.cover.show(), Show::Window, "it may want more than an area");
    s.gathered(wants(&[("a", &[Area::DmList]), ("b", &[Area::Chat])]), t);
    assert_eq!((s.cover.show(), s.cover.wanted.always.len()), (Show::Pieces, 2));
    s.gathered(None, t);
    assert_eq!(s.cover.wanted.always.len(), 2, "what was known still counts");
    s.gathered(wants(&[]), t);
    assert_eq!(s.cover.show(), Show::Nothing);
}

#[test]
fn an_update_or_a_pull_doesnt_uncover_a_stream() {
    let (mut s, t) = (State::default(), Instant::now());
    s.gathered(wants(&[("a", &[Area::DmList])]), t);
    s.start(Sharing::Screen, mine, t);
    s.event("STREAM_CREATE", &yours(), mine, t);
    (s.cover.placed, s.cover.window) = (true, Some(WINDOW));
    s.cover.listed = Some(drawn(&[]));
    s.kept.insert("a".into(), (areas(&[Area::DmList]).into(), t));
    s.gathered(wants(&[]), t);
    assert_eq!(s.cover.show(), Show::Pieces, "not even for a moment");
    s.gathered(wants(&[]), t + RELOAD * 100);
    assert!(s.cover.needed(), "as long as the stream runs");
    s.gathered(wants(&[("a", &[Area::Chat])]), t);
    assert!(s.kept.is_empty() && s.cover.wanted == areas(&[Area::Chat]), "it's back, and says so itself");

    s.kept.insert("b".into(), (areas(&[Area::Window]).into(), t));
    s.event("STREAM_DELETE", &yours(), mine, t);
    s.gathered(wants(&[]), t + RELOAD);
    assert!(s.kept.is_empty() && s.cover.wanted.is_empty(), "gone with the stream");
}
