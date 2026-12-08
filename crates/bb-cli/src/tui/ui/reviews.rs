use super::{
    Focus, Frame, Line, Paragraph, Rect, State, Theme, Viewport, clean_inline, list, panel, source,
};
use crate::tui::{
    review::{Entry, ReviewPage},
    state::Panel,
};
use ratatui::{
    layout::{Constraint, Layout},
    widgets::Wrap,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn draw(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &State,
    page: ReviewPage,
    viewport: &mut Viewport,
    theme: Theme,
) {
    let reviews = &state.reviews;
    let focused = state.focused(Focus::Runs);
    if state.pending_from(Focus::Repositories) {
        super::pending(
            frame,
            area,
            "Repository",
            "Waiting for repository selection…",
            focused,
            theme,
        );
        return;
    }
    let mut renderer = ReviewPane {
        frame,
        area,
        state,
        viewport,
        theme,
    };
    match page {
        ReviewPage::Queues => renderer.list(
            &reviews.queues,
            "Queues",
            "No merge queues configured",
            "Enter Open queue",
            |queue| {
                format!(
                    "{}  {}  {}",
                    clean_inline(&queue.name),
                    clean_inline(&queue.state),
                    queue.uuid
                )
            },
        ),
        ReviewPage::Entries(_) => {
            let name = reviews
                .queues
                .items
                .get(reviews.queues.selected)
                .map_or_else(String::new, |queue| clean_inline(&queue.name));
            renderer.list(
                &reviews.entries,
                &format!("Queue entries · {name}"),
                "No current queue entries",
                "Enter Pipeline · Esc Queues",
                entry_line,
            );
        }
        ReviewPage::PullRequests => renderer.list(
            &reviews.prs,
            "Pull requests",
            "No open pull requests",
            "Enter PR details",
            |pr| format!("#{}  {}", pr.number, clean_inline(&pr.title)),
        ),
        ReviewPage::Checks(id) => detail(frame, area, state, id, viewport, theme),
    }
}

struct ReviewPane<'a, 'frame> {
    frame: &'a mut Frame<'frame>,
    area: Rect,
    state: &'a State,
    viewport: &'a mut Viewport,
    theme: Theme,
}

impl ReviewPane<'_, '_> {
    fn list<T>(
        &mut self,
        items: &Panel<T>,
        title: &str,
        empty: &str,
        hint: &str,
        row: impl Fn(&T) -> String,
    ) {
        let focused = self.state.focused(Focus::Runs);
        let title = format!("{title}{}", source(items.cached, items.updated));
        if items.items.is_empty() {
            let message = self.state.reviews.error.as_deref().unwrap_or_else(|| {
                if self.state.repository.is_none() {
                    "Select a repository"
                } else if items.updated > 0 {
                    empty
                } else if items.cached {
                    "No cached data for this view"
                } else {
                    "Loading…"
                }
            });
            self.frame.render_widget(
                Paragraph::new(clean_inline(message))
                    .wrap(Wrap { trim: false })
                    .block(panel(&title, focused, self.theme)),
                self.area,
            );
            return;
        }
        let hint = if items.items.len() == crate::tui::review::REVIEW_LIMIT {
            format!("10,000 item limit · {hint}")
        } else {
            hint.to_owned()
        };
        list(
            self.frame,
            self.area,
            &title,
            items.selected,
            items.items.len(),
            focused,
            self.theme,
            |index| Line::raw(row(&items.items[index])),
            &hint,
            self.viewport,
            &format!("{:?}:{:?}", self.state.repository, self.state.reviews.page),
        );
    }
}

fn entry_line(entry: &Entry) -> String {
    let rank = entry
        .rank
        .map_or_else(|| "Unranked".into(), |n| format!("{n}."));
    let status = clean_inline(entry.status.as_deref().unwrap_or("Unknown status"));
    let pr = entry
        .pr_number
        .map_or_else(|| "PR #?".into(), |n| format!("PR #{n}"));
    let run = entry.pipeline.as_ref().map_or_else(
        || "No pipeline".into(),
        |pipeline| {
            let id = pipeline.number.map_or_else(
                || {
                    pipeline
                        .uuid
                        .as_deref()
                        .map_or_else(|| "ID unavailable".into(), clean_inline)
                },
                |n| format!("#{n}"),
            );
            let status = pipeline
                .status
                .as_deref()
                .map_or_else(String::new, |status| format!(" {}", clean_inline(status)));
            format!("Pipeline {id}{status}")
        },
    );
    let title = clean_inline(entry.pr_title.as_deref().unwrap_or(""));
    format!("{rank} {status}  {pr}  {run}  {title}")
}

fn detail(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &State,
    id: bb_api::PullRequestId,
    viewport: &mut Viewport,
    theme: Theme,
) {
    let reviews = &state.reviews;
    let checks = &reviews.checks;
    let title = format!(
        "PR #{id} · Merge checks{}",
        source(checks.cached, checks.updated)
    );
    let block = panel(&title, state.focused(Focus::Runs), theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let mut lines = Vec::new();
    let mut push = |text: &str| wrap_line(&mut lines, text, usize::from(body.width).max(1));
    if let Some(pr) = reviews.selected_pr() {
        push(&clean_inline(&pr.title));
        push(&format!("Source: {}", clean_inline(&pr.source)));
        let keys = crate::issue_keys::detect(&pr.source, Some(&pr.title));
        push(&format!(
            "Issue keys: {}",
            if keys.is_empty() {
                "None detected".into()
            } else {
                keys.join(", ")
            }
        ));
    }
    push("");
    if let Some(error) = &reviews.error {
        push(&clean_inline(error));
    }
    if checks.updated == 0 {
        if reviews.error.is_none() {
            push(if checks.cached {
                "Merge checks have not been cached"
            } else {
                "Loading merge checks…"
            });
        }
    } else {
        for line in &checks.items {
            push(line);
        }
    }
    let start = viewport.scroll_to(
        reviews.scroll,
        lines.len(),
        body.height,
        &format!("pr:{id}"),
    );
    let visible: Vec<_> = lines
        .into_iter()
        .skip(start)
        .take(usize::from(body.height))
        .map(Line::raw)
        .collect();
    frame.render_widget(Paragraph::new(visible), body);
    frame.render_widget(
        Paragraph::new("↑↓ Scroll · r Retry · Esc PR list").style(theme.muted),
        footer,
    );
}

// Hard-wrap long identifiers and check evidence without splitting a terminal grapheme.
fn wrap_line(lines: &mut Vec<String>, text: &str, width: usize) {
    let mut line = String::new();
    let mut used: usize = 0;
    for grapheme in text.graphemes(true) {
        let columns = grapheme.width();
        if used > 0 && used.saturating_add(columns) > width {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push_str(grapheme);
        used += columns;
    }
    lines.push(line);
}
