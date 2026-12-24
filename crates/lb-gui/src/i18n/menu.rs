//! The macOS menu bar in Korean. The menu spec (app/macos.rs) is written in English and its
//! titles are translated when the NSMenuItems are made, so the spec and its tests stay
//! language-neutral. Wording follows the Korean macOS menus (e.g. "Ladybird 가리기").

use super::{Locale, current};

const KO: &[(&str, &str)] = &[
    ("Ladybird", "Ladybird"),
    ("About Ladybird", "Ladybird에 관하여"),
    ("Settings\u{2026}", "설정\u{2026}"),
    ("Reload Config", "설정 다시 불러오기"),
    ("Edit init.lua", "init.lua 편집"),
    ("Hide Ladybird", "Ladybird 가리기"),
    ("Hide Others", "기타 가리기"),
    ("Show All", "모두 보기"),
    ("Quit Ladybird", "Ladybird 종료"),
    ("Shell", "셸"),
    ("New Tab", "새 탭"),
    ("New Tab on Host\u{2026}", "호스트에 새 탭\u{2026}"),
    ("New Session", "새 세션"),
    ("Split Right", "오른쪽으로 분할"),
    ("Split Down", "아래로 분할"),
    ("Split Left", "왼쪽으로 분할"),
    ("Split Up", "위로 분할"),
    ("Fork Pane", "패널 분기"),
    ("Restart Pane", "패널 다시 시작"),
    ("Close Pane", "패널 닫기"),
    ("Close Tab", "탭 닫기"),
    ("Undo Close", "닫기 취소"),
    ("Layouts\u{2026}", "레이아웃\u{2026}"),
    (
        "Save Session as Layout\u{2026}",
        "세션을 레이아웃으로 저장\u{2026}",
    ),
    ("Edit", "편집"),
    ("Copy", "복사하기"),
    ("Paste", "붙여넣기"),
    ("Copy Command Output", "명령 출력 복사하기"),
    ("Copy Context\u{2026}", "컨텍스트 복사하기\u{2026}"),
    ("Send Context\u{2026}", "컨텍스트 보내기\u{2026}"),
    ("Find\u{2026}", "찾기\u{2026}"),
    ("Find in All Panes\u{2026}", "모든 패널에서 찾기\u{2026}"),
    ("Command History\u{2026}", "명령 기록\u{2026}"),
    ("Open Link or File\u{2026}", "링크 또는 파일 열기\u{2026}"),
    ("Clear", "지우기"),
    ("View", "보기"),
    ("Command Palette", "명령 팔레트"),
    ("Sessions", "세션"),
    ("Sidebar", "사이드바"),
    ("Activity", "활동"),
    ("Zoom Pane", "패널 확대"),
    ("Resize Panes", "패널 크기 조절"),
    ("Bigger", "크게"),
    ("Smaller", "작게"),
    ("Actual Size", "실제 크기"),
    ("Previous Command", "이전 명령"),
    ("Next Command", "다음 명령"),
    ("Agents", "에이전트"),
    ("Go to Waiting Agent", "기다리는 에이전트로 이동"),
    ("Overview", "개요"),
    ("Review Worktrees\u{2026}", "워크트리 검토\u{2026}"),
    ("Fleets", "플릿"),
    ("Window", "윈도우"),
    ("Minimize", "최소화"),
    ("Zoom", "확대/축소"),
    ("Enter Full Screen", "전체 화면 시작"),
    ("Next Tab", "다음 탭"),
    ("Previous Tab", "이전 탭"),
    ("Focus Left", "왼쪽 패널로 이동"),
    ("Focus Right", "오른쪽 패널로 이동"),
    ("Focus Up", "위쪽 패널로 이동"),
    ("Focus Down", "아래쪽 패널로 이동"),
    ("Bring All to Front", "모두 앞으로 가져오기"),
    ("Help", "도움말"),
    ("Search Actions\u{2026}", "동작 검색\u{2026}"),
    ("Keyboard Shortcuts", "키보드 단축키"),
    ("Getting Started", "시작하기"),
];

/// A menu title in the current locale (unknown titles stay as they are).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn menu(en: &str) -> &str {
    match current() {
        Locale::En => en,
        Locale::Ko => KO.iter().find(|(e, _)| *e == en).map_or(en, |(_, k)| k),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn every_menu_title_has_korean() {
        let spec = crate::app::macos::menu_spec(&|_| None);
        let mut missing = Vec::new();
        for s in &spec {
            let mut titles = vec![s.title.as_str()];
            titles.extend(s.items.iter().flatten().map(|i| i.title.as_str()));
            for t in titles {
                if !KO.iter().any(|(e, _)| *e == t) {
                    missing.push(t.to_owned());
                }
            }
        }
        assert!(
            missing.is_empty(),
            "menu titles without Korean: {missing:?}"
        );
        let prev = current();
        super::super::set(Locale::Ko);
        assert_eq!(menu("Quit Ladybird"), "Ladybird 종료");
        assert_eq!(menu("Something new"), "Something new");
        super::super::set(Locale::En);
        assert_eq!(menu("Quit Ladybird"), "Quit Ladybird");
        super::super::set(prev);
    }
}
