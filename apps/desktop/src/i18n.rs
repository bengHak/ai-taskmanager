pub use aitm::locale::{Locale, LocalePreference, current as locale, current_preference};

include!(concat!(env!("OUT_DIR"), "/desktop_i18n.rs"));

#[cfg(test)]
mod tests {
    use super::{DESKTOP_MISSING_ENTRIES, Locale, Msg, plural_for, tr_for};

    fn contains_hangul(s: &str) -> bool {
        s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
    }

    fn contains_kana(s: &str) -> bool {
        s.chars().any(|c| {
            ('\u{3040}'..='\u{309F}').contains(&c) || ('\u{30A0}'..='\u{30FF}').contains(&c)
        })
    }

    #[test]
    fn desktop_catalog_is_complete_and_linguistically_valid_for_all_eight_locales() {
        assert!(
            DESKTOP_MISSING_ENTRIES.is_empty(),
            "missing desktop catalog entries: {DESKTOP_MISSING_ENTRIES:?}"
        );
        assert!(
            Msg::ALL.len() >= 800,
            "expected comprehensive desktop catalog, found {}",
            Msg::ALL.len()
        );

        let mut ja_kana_count = 0usize;
        let mut zh_distinct_count = 0usize;

        for &msg in Msg::ALL {
            for loc in Locale::ALL {
                let text = tr_for(loc, msg);
                assert!(
                    !text.trim().is_empty(),
                    "empty desktop catalog value for {} in {}",
                    msg.key(),
                    loc.code()
                );
                if loc != Locale::Ko {
                    assert!(
                        !contains_hangul(text),
                        "unexpected Hangul in {} for {}: {text:?}",
                        loc.code(),
                        msg.key()
                    );
                }
            }
            if contains_kana(tr_for(Locale::Ja, msg)) {
                ja_kana_count += 1;
            }
            if tr_for(Locale::ZhCn, msg) != tr_for(Locale::ZhTw, msg) {
                zh_distinct_count += 1;
            }
        }

        assert!(
            ja_kana_count >= Msg::ALL.len() / 2,
            "expected natural Japanese Kana across desktop catalog (found {ja_kana_count}/{})",
            Msg::ALL.len()
        );
        assert!(
            zh_distinct_count >= Msg::ALL.len() / 2,
            "expected distinct Traditional vs Simplified Chinese across desktop catalog (found {zh_distinct_count}/{})",
            Msg::ALL.len()
        );
    }

    #[test]
    fn desktop_plural_rules_honor_french_zero_singular_and_cjk_invariable() {
        // English: 0 -> other, 1 -> one, 2 -> other
        assert_eq!(
            plural_for(
                Locale::En,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                0
            ),
            "0 sessions"
        );
        assert_eq!(
            plural_for(
                Locale::En,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                1
            ),
            "1 session"
        );
        assert_eq!(
            plural_for(
                Locale::En,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                5
            ),
            "5 sessions"
        );
        // French: 0 and 1 -> singular, 2 -> plural
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                0
            ),
            "0 session"
        );
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                1
            ),
            "1 session"
        );
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                2
            ),
            "2 sessions"
        );
        // German & Spanish: 1 -> singular, 0 & 2 -> plural
        assert_eq!(
            plural_for(
                Locale::De,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                1
            ),
            "1 Sitzung"
        );
        assert_eq!(
            plural_for(
                Locale::De,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                0
            ),
            "0 Sitzungen"
        );
        assert_eq!(
            plural_for(
                Locale::Es,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                1
            ),
            "1 sesión"
        );
        assert_eq!(
            plural_for(
                Locale::Es,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                2
            ),
            "2 sesiones"
        );
        // CJK: invariable
        assert_eq!(
            plural_for(
                Locale::Ko,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                1
            ),
            "1개 세션"
        );
        assert_eq!(
            plural_for(
                Locale::Ja,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                1
            ),
            "1セッション"
        );
        assert_eq!(
            plural_for(
                Locale::ZhCn,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                2
            ),
            "2个会话"
        );
        assert_eq!(
            plural_for(
                Locale::ZhTw,
                Msg::CommonSessionCountOne,
                Msg::CommonSessionCountOther,
                2
            ),
            "2個工作階段"
        );
        // French unread badge CLDR pluralization: 0/1 singular ("non lu"), 2+ plural ("non lus")
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::CommonUnreadCountOne,
                Msg::CommonUnreadCountOther,
                0
            ),
            "0 non lu"
        );
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::CommonUnreadCountOne,
                Msg::CommonUnreadCountOther,
                1
            ),
            "1 non lu"
        );
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::CommonUnreadCountOne,
                Msg::CommonUnreadCountOther,
                2
            ),
            "2 non lus"
        );
        // French Doctor summary pluralization
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::DoctorSummaryIssuesOne,
                Msg::DoctorSummaryIssuesOther,
                1
            ),
            "1 problème d'observation"
        );
        assert_eq!(
            plural_for(
                Locale::Fr,
                Msg::DoctorSummaryIssuesOne,
                Msg::DoctorSummaryIssuesOther,
                2
            ),
            "2 problèmes d'observation"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn top_nav_bar_fits_without_clipping_or_overlap_across_all_eight_locales() {
        use crate::{Board, Page, feed::Feed, style::density, update};
        use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};

        let tab_ids = [
            "nav-tab-monitor",
            "nav-tab-performance",
            "nav-tab-usage",
            "nav-tab-tool-calls",
            "nav-tab-history",
            "nav-tab-settings",
            "nav-doctor-status",
            "nav-search-box",
        ];

        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (vw, vh) in [(1440., 900.), (1060., 760.), (820., 540.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let window = app.open_window(size(px(vw), px(vh)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut board = Board::new(w, c, &feed, &updater);
                        board.page = Page::Monitor;
                        board
                    });
                    let board = window.root(&mut app).unwrap();
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    for (idx, page) in [
                        Page::Monitor,
                        Page::Monitor,
                        Page::Performance,
                        Page::Usage,
                        Page::ToolCalls,
                        Page::History,
                        Page::Settings,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        cx.update(|w, c| {
                            board.update(c, |b, c| {
                                b.page = page;
                                b.status = (idx != 0).then(|| "offline".to_owned());
                                c.notify();
                            });
                            w.draw(c).clear(c)
                        });
                        let mut items = Vec::new();
                        for id in tab_ids {
                            if id == "nav-search-box" && page == Page::Settings {
                                continue;
                            }
                            let b = cx.debug_bounds(id).unwrap_or_else(|| {
                                panic!("missing {id:?} for {loc:?} at {vw}x{vh}")
                            });
                            if id == "nav-search-box" {
                                assert!(
                                    b.size.width >= px(if vw == 820. { 128. } else { 190. }),
                                    "search squeezed {loc:?} {vw}: {b:?}"
                                );
                            }
                            items.push((id, b));
                        }

                        let mut prev_right = px(0.);
                        for (name, b) in &items {
                            assert!(
                                b.size.width > px(0.) && b.size.height > px(0.),
                                "collapsed nav element {name} for {loc:?} at {vw}x{vh}: {b:?}"
                            );
                            assert!(
                                b.left() >= px(0.) && b.right() <= px(vw + 0.5),
                                "nav element {name} overflowed {vw}px for {loc:?}: {b:?}"
                            );
                            assert!(
                                b.bottom() <= px(density::TOP_BAR_H + 1.0),
                                "nav element {name} wrapped below top bar for {loc:?} at {vw}x{vh}: {b:?}"
                            );
                            assert!(
                                prev_right <= b.left() + px(0.5),
                                "nav element {name} overlapped previous item for {loc:?} at {vw}x{vh}: prev_right={prev_right:?}, cur={b:?}"
                            );
                            prev_right = b.right();
                        }
                    }
                }
            });
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn settings_language_picker_fits_without_clipping_or_overlap_across_all_eight_locales() {
        use crate::{Board, feed::Feed, settings::SettingsSection, update};
        use gpui::{AppContext as _, Bounds, Pixels, TestAppContext, VisualTestContext, px, size};

        let overlaps_2d = |a: Bounds<Pixels>, b: Bounds<Pixels>| {
            a.left() + px(0.5) < b.right()
                && b.left() + px(0.5) < a.right()
                && a.top() + px(0.5) < b.bottom()
                && b.top() + px(0.5) < a.bottom()
        };

        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (vw, vh) in [(1440., 900.), (820., 540.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let window = app.open_window(size(px(vw), px(vh)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut board = Board::new(w, c, &feed, &updater);
                        board.open_settings(SettingsSection::General);
                        board
                    });
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    cx.update(|w, c| w.draw(c).clear(c));

                    let ids = [
                        "locale-auto",
                        "locale-en",
                        "locale-ko",
                        "locale-ja",
                        "locale-zh-CN",
                        "locale-zh-TW",
                        "locale-es",
                        "locale-de",
                        "locale-fr",
                    ];

                    let mut boxes = Vec::new();
                    for id in ids {
                        let b = cx.debug_bounds(id).unwrap_or_else(|| {
                            panic!("missing {id} button for {loc:?} at {vw}x{vh}")
                        });
                        assert!(
                            b.size.width > px(0.) && b.size.height > px(0.),
                            "collapsed {id} for {loc:?} at {vw}x{vh}: {b:?}"
                        );
                        assert!(
                            b.left() >= px(0.) && b.right() <= px(vw + 0.5),
                            "{id} clipped outside {vw}px viewport for {loc:?}: {b:?}"
                        );
                        boxes.push((id, b));
                    }

                    for i in 0..boxes.len() {
                        for j in (i + 1)..boxes.len() {
                            assert!(
                                !overlaps_2d(boxes[i].1, boxes[j].1),
                                "locale buttons {} and {} overlapped for {loc:?} at {vw}x{vh}: {:?} vs {:?}",
                                boxes[i].0,
                                boxes[j].0,
                                boxes[i].1,
                                boxes[j].1
                            );
                        }
                    }
                }
            });
        }
    }
}
