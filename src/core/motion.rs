//! Where a motion lands, and what a motion spans.
//!
//! Everything here is a pure function of the rope and a selection, which is what makes a vim
//! layer possible outside the component: an operator asks [`motion_range`] what `d2w` would
//! take, and gets the same answer the motion itself would move by.

use ropey::Rope;

use crate::command::Motion;
use crate::core::position::{self, Affinity};
use crate::core::selection::Selection;
use crate::core::words;

/// What a motion needs to know about the view.
#[derive(Clone, Copy, Debug, Default)]
pub struct MotionContext {
    /// How many whole lines the viewport shows, for the page motions.
    pub viewport_lines: usize,
}

/// Where `motion`, applied `count` times, takes the head of `selection`.
///
/// The returned selection is collapsed to the destination when `extend` is false, and keeps its
/// anchor when `extend` is true. The goal column survives vertical movement and resets on
/// everything else.
pub fn apply(
    rope: &Rope,
    selection: Selection,
    motion: Motion,
    count: u32,
    extend: bool,
    context: MotionContext,
) -> Selection {
    let count = count.max(1);
    let mut head = selection.head;
    let mut goal = selection.goal_col;

    match motion {
        Motion::Up
        | Motion::Down
        | Motion::PageUp
        | Motion::PageDown
        | Motion::HalfPageUp
        | Motion::HalfPageDown => {
            let lines_per = match motion {
                Motion::Up | Motion::Down => 1,
                Motion::PageUp | Motion::PageDown => context.viewport_lines.max(1),
                _ => (context.viewport_lines / 2).max(1),
            };
            let down = matches!(
                motion,
                Motion::Down | Motion::PageDown | Motion::HalfPageDown
            );
            // Leaving a selection vertically starts from the edge facing the direction of travel.
            if !extend && !selection.is_caret() {
                head = if down {
                    selection.end()
                } else {
                    selection.start()
                };
                if head != selection.head {
                    goal = None;
                }
            }
            let by = lines_per * count as usize;
            let line = position::line_of(rope, head);
            let column = goal
                .map(|goal| goal as usize)
                .unwrap_or_else(|| position::grapheme_col(rope, head));
            goal = Some(column as u32);
            let target = if down {
                (line + by).min(position::line_count(rope).saturating_sub(1))
            } else {
                line.saturating_sub(by)
            };
            head = position::byte_at_col(rope, target, column);
        }
        Motion::Left => {
            // Collapsing a selection with Left lands on its start without stepping past it.
            let steps = if !extend && !selection.is_caret() {
                head = selection.start();
                count - 1
            } else {
                count
            };
            for _ in 0..steps {
                let prev = position::prev_grapheme(rope, head);
                if prev == head {
                    break;
                }
                head = prev;
            }
            goal = None;
        }
        Motion::Right => {
            // Collapsing a selection with Right lands on its end without stepping past it.
            let steps = if !extend && !selection.is_caret() {
                head = selection.end();
                count - 1
            } else {
                count
            };
            for _ in 0..steps {
                let next = position::next_grapheme(rope, head);
                if next == head {
                    break;
                }
                head = next;
            }
            goal = None;
        }
        Motion::WordForward { big } => {
            for _ in 0..count {
                head = words::next_word_start(rope, head, big);
            }
            goal = None;
        }
        Motion::WordBackward { big } => {
            for _ in 0..count {
                head = words::prev_word_start(rope, head, big);
            }
            goal = None;
        }
        Motion::WordEnd { big } => {
            for _ in 0..count {
                head = words::word_end(rope, head, big);
            }
            goal = None;
        }
        Motion::LineStart => {
            head = position::line_start(rope, position::line_of(rope, head));
            goal = None;
        }
        Motion::LineFirstNonBlank => {
            let line = position::line_of(rope, head);
            head = first_non_blank(rope, line);
            goal = None;
        }
        Motion::LineSmartStart => {
            let line = position::line_of(rope, head);
            let first = first_non_blank(rope, line);
            let start = position::line_start(rope, line);
            head = if head == first { start } else { first };
            goal = None;
        }
        Motion::LineEnd => {
            let line = position::line_of(rope, head);
            let target = line + count as usize - 1;
            head = position::line_end(
                rope,
                target.min(position::line_count(rope).saturating_sub(1)),
            );
            goal = None;
        }
        Motion::LineSmartEnd => {
            let line = position::line_of(rope, head);
            let target = (line + count as usize - 1)
                .min(position::line_count(rope).saturating_sub(1));
            let end = position::line_end(rope, target);
            let last = last_non_blank(rope, target);
            head = if count == 1 && head == last {
                end
            } else if count == 1 {
                last
            } else {
                end
            };
            goal = None;
        }
        Motion::DocumentStart => {
            head = 0;
            goal = None;
        }
        Motion::DocumentEnd => {
            head = rope.len_bytes();
            goal = None;
        }
        Motion::GotoLine(line) => {
            let line = line.min(position::line_count(rope).saturating_sub(1));
            head = first_non_blank(rope, line);
            goal = None;
        }
        Motion::To(byte) => {
            head = position::snap(rope, byte);
            goal = None;
        }
    }

    Selection {
        anchor: if extend { selection.anchor } else { head },
        head,
        affinity: Affinity::default(),
        goal_col: goal,
    }
}

/// The first non-whitespace byte of `line`, or its end when it is all whitespace.
pub fn first_non_blank(rope: &Rope, line: usize) -> usize {
    let start = position::line_start(rope, line);
    let text = position::line_text(rope, line);
    match text.find(|character: char| !character.is_whitespace()) {
        Some(offset) => start + offset,
        None => position::line_end(rope, line),
    }
}

/// The byte just past the last non-whitespace character of `line`, or its start when all blank.
pub fn last_non_blank(rope: &Rope, line: usize) -> usize {
    let start = position::line_start(rope, line);
    let text = position::line_text(rope, line);
    start + text.trim_end().len()
}

/// The byte range `motion` spans from `selection`, as an operator takes it.
///
/// Charwise operators span from the head to where the motion lands; an inclusive motion (`e`)
/// takes its landing grapheme too. `linewise` widens to whole lines including their breaks,
/// which is what `dd` and `d j` take.
pub fn motion_range(
    rope: &Rope,
    selection: Selection,
    motion: Motion,
    count: u32,
    linewise: bool,
    context: MotionContext,
) -> std::ops::Range<usize> {
    if linewise {
        // The lines from the head's line through the motion's landing line. `dd` is `d` with a
        // vertical motion of zero lines, so an adjusted count of zero applies no motion at all.
        let adjusted = count.max(1).saturating_sub(linewise_count_adjust(motion));
        let landed = if adjusted == 0 {
            selection
        } else {
            apply(rope, selection, motion, adjusted, false, context)
        };
        let from_line =
            position::line_of(rope, selection.head).min(position::line_of(rope, landed.head));
        let to_line =
            position::line_of(rope, selection.head).max(position::line_of(rope, landed.head));
        let start = position::line_start(rope, from_line);
        let end = if to_line + 1 >= position::line_count(rope) {
            rope.len_bytes()
        } else {
            position::line_start(rope, to_line + 1)
        };
        return start..end;
    }
    let landed = apply(rope, selection, motion, count, false, context);
    let inclusive = matches!(motion, Motion::WordEnd { .. });
    let (from, to) = if landed.head >= selection.head {
        (
            selection.head,
            if inclusive {
                position::next_grapheme(rope, landed.head)
            } else {
                landed.head
            },
        )
    } else {
        (landed.head, selection.head)
    };
    from..to
}

/// How a count aims a linewise motion.
///
/// `2dd` deletes this line and the next: the motion inside it is one `Down`, not two. Vertical
/// motions inside a linewise operator span `count` lines, so one application is subtracted;
/// jumps are used as they are.
fn linewise_count_adjust(motion: Motion) -> u32 {
    match motion {
        Motion::Down | Motion::Up => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rope(text: &str) -> Rope {
        Rope::from_str(text)
    }

    fn caret(at: usize) -> Selection {
        Selection::caret(at)
    }

    const NO_VIEW: MotionContext = MotionContext { viewport_lines: 0 };

    #[test]
    fn left_and_right_cross_line_boundaries() {
        let rope = rope("ab\ncd");
        let sel = apply(&rope, caret(1), Motion::Right, 2, false, NO_VIEW);
        assert_eq!(sel.head, 3, "right wraps onto the next line");
        let sel = apply(&rope, caret(3), Motion::Left, 1, false, NO_VIEW);
        assert_eq!(sel.head, 2, "left wraps onto the previous line end");
        let sel = apply(&rope, caret(4), Motion::Left, 10, false, NO_VIEW);
        assert_eq!(sel.head, 0, "left stops at document start");
        let sel = apply(&rope, caret(1), Motion::Right, 10, false, NO_VIEW);
        assert_eq!(sel.head, 5, "right stops at document end");
    }

    #[test]
    fn smart_home_toggles_between_first_non_blank_and_line_start() {
        let rope = rope("    code");
        let first = apply(&rope, caret(8), Motion::LineSmartStart, 1, false, NO_VIEW);
        assert_eq!(first.head, 4);
        let start = apply(&rope, first, Motion::LineSmartStart, 1, false, NO_VIEW);
        assert_eq!(start.head, 0);
        let back = apply(&rope, start, Motion::LineSmartStart, 1, false, NO_VIEW);
        assert_eq!(back.head, 4);
    }

    #[test]
    fn smart_end_toggles_between_last_non_blank_and_line_end() {
        let rope = rope("    code   ");
        let last = apply(&rope, caret(0), Motion::LineSmartEnd, 1, false, NO_VIEW);
        assert_eq!(last.head, 8);
        let end = apply(&rope, last, Motion::LineSmartEnd, 1, false, NO_VIEW);
        assert_eq!(end.head, 11);
        let back = apply(&rope, end, Motion::LineSmartEnd, 1, false, NO_VIEW);
        assert_eq!(back.head, 8);
    }

    #[test]
    fn vertical_movement_keeps_the_goal_column() {
        let rope = rope("abcdef\nab\nabcdef");
        let down = apply(&rope, caret(4), Motion::Down, 1, false, NO_VIEW);
        assert_eq!(down.head, 9, "clamped to the short line's end");
        assert_eq!(down.goal_col, Some(4));
        let down_again = apply(&rope, down, Motion::Down, 1, false, NO_VIEW);
        assert_eq!(down_again.head, 14, "the goal column comes back");
    }

    #[test]
    fn counts_multiply_motions() {
        let rope = rope("one two three four");
        let sel = apply(
            &rope,
            caret(0),
            Motion::WordForward { big: false },
            2,
            false,
            NO_VIEW,
        );
        assert_eq!(sel.head, 8);
    }

    #[test]
    fn goto_line_lands_on_the_first_non_blank() {
        let rope = rope("one\n   two\nthree");
        let sel = apply(&rope, caret(0), Motion::GotoLine(1), 1, false, NO_VIEW);
        assert_eq!(sel.head, 7);
    }

    #[test]
    fn extending_keeps_the_anchor() {
        let rope = rope("one two");
        let sel = apply(
            &rope,
            caret(0),
            Motion::WordForward { big: false },
            1,
            true,
            NO_VIEW,
        );
        assert_eq!(sel.anchor, 0);
        assert_eq!(sel.head, 4);
    }

    #[test]
    fn a_charwise_range_spans_head_to_landing() {
        let rope = rope("one two three");
        let range = motion_range(
            &rope,
            caret(0),
            Motion::WordForward { big: false },
            1,
            false,
            NO_VIEW,
        );
        assert_eq!(range, 0..4, "dw takes the trailing space");
    }

    #[test]
    fn word_end_is_inclusive_for_operators() {
        let rope = rope("one two");
        let range = motion_range(
            &rope,
            caret(0),
            Motion::WordEnd { big: false },
            1,
            false,
            NO_VIEW,
        );
        assert_eq!(range, 0..3, "de takes the whole word");
    }

    #[test]
    fn a_linewise_range_takes_whole_lines() {
        let rope = rope("one\ntwo\nthree");
        let range = motion_range(&rope, caret(5), Motion::Down, 1, true, NO_VIEW);
        assert_eq!(range, 4..8, "dd with count 1 takes the current line");
        let range = motion_range(&rope, caret(5), Motion::Down, 2, true, NO_VIEW);
        assert_eq!(range, 4..13, "2dd takes this line and the next");
    }

    #[test]
    fn left_and_right_collapse_selections_to_the_facing_edge() {
        let rope = rope("one\ntwo\nthree");
        let all = Selection::new(0, rope.len_bytes());
        let left = apply(&rope, all, Motion::Left, 1, false, NO_VIEW);
        assert_eq!(left.anchor, 0);
        assert_eq!(left.head, 0);

        let backward = Selection::new(rope.len_bytes(), 0);
        let right = apply(&rope, backward, Motion::Right, 1, false, NO_VIEW);
        assert_eq!(right.anchor, rope.len_bytes());
        assert_eq!(right.head, rope.len_bytes());

        let inner = Selection::new(2, 6);
        assert_eq!(apply(&rope, inner, Motion::Left, 1, false, NO_VIEW).head, 2);
        assert_eq!(
            apply(&rope, inner, Motion::Right, 1, false, NO_VIEW).head,
            6
        );
    }

    #[test]
    fn up_and_down_leave_selections_from_the_facing_edge() {
        let rope = rope("one\ntwo\nthree\nfour");
        let all = Selection::new(0, rope.len_bytes());
        assert_eq!(apply(&rope, all, Motion::Up, 1, false, NO_VIEW).head, 0);
        assert_eq!(
            apply(&rope, all, Motion::Down, 1, false, NO_VIEW).head,
            rope.len_bytes()
        );
    }

    #[test]
    fn the_last_line_deletes_without_a_break_after_it() {
        let rope = rope("one\ntwo");
        let range = motion_range(&rope, caret(5), Motion::Down, 1, true, NO_VIEW);
        assert_eq!(range, 4..7);
    }
}
