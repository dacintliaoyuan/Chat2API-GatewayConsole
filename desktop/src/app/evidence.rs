use super::*;
use gpui_kit::EventEmitter;

pub(crate) enum Target {
    Request(String),
    History(String),
    Group(RequestPreset),
    Login { round: u64, key: Option<String> },
}
impl EventEmitter<Target> for LogsPage {}
impl EventEmitter<Target> for RequestsPage {}
impl EventEmitter<Target> for ModelsPage {}

/// Retain the original entities (including scroll handles and filter snapshots).
pub(super) struct Visit {
    origin: Page,
    pub view: AnyView,
    requests: Option<gpui_kit::WeakEntity<RequestsPage>>,
    pub preset: Option<RequestPreset>,
    _events: Subscription,
}
pub(super) fn connect<T: EventEmitter<Target> + 'static>(
    page: &gpui_kit::Entity<T>,
    window: &mut Window,
    cx: &mut Context<ConsoleApp>,
) -> Subscription {
    cx.subscribe_in(page, window, |app, _, event: &Target, w, cx| match event {
        Target::Request(id) => app.open_evidence(Target::Request(id.clone()), w, cx),
        Target::History(id) => app.open_evidence(Target::History(id.clone()), w, cx),
        _ => {}
    })
}
impl ConsoleApp {
    pub(super) fn hide_request_body(&self, cx: &mut Context<Self>) {
        if self.page != Page::Requests {
            return;
        }
        let page = match self.trail.last() {
            Some(visit) => visit.requests.as_ref().and_then(|v| v.upgrade()),
            None => Some(self.requests.clone()),
        };
        if let Some(page) = page {
            page.update(cx, |page, cx| page.hide_capture(cx));
        }
    }
    pub(super) fn return_to_origin(&mut self, cx: &mut Context<Self>) {
        if let Some(v) = self.trail.pop() {
            self.page = v.origin;
            cx.notify();
        }
    }
    pub(super) fn open_evidence(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        self.hide_request_body(cx);
        let mut requests = None;
        let origin = self.page;
        let mut preset = None;
        let (view, events): (AnyView, Subscription) = match target {
            Target::Request(_) | Target::Group(_) => {
                let page = cx.new(|cx| RequestsPage::new(cx, self.services.clone()));
                let now = self
                    ._overview
                    .read(cx)
                    .last_refresh()
                    .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
                if let Target::Group(p) = target {
                    preset = Some(p);
                }
                let id = if let Target::Request(id) = target {
                    Some(id)
                } else {
                    None
                };
                page.update(cx, |p, cx| p.locate(id, preset, now, cx));
                requests = Some(page.downgrade());
                self.page = Page::Requests;
                (page.clone().into(), connect(&page, w, cx))
            }
            Target::History(_) | Target::Login { .. } => {
                let page = cx.new(|cx| LogsPage::new(cx, self.services.clone()));
                page.update(cx, |p, cx| p.locate(target, cx));
                self.page = Page::Logs;
                (page.clone().into(), connect(&page, w, cx))
            }
        };
        self.trail.push(Visit {
            origin,
            requests,
            view,
            preset,
            _events: events,
        });
        cx.notify();
    }
}
