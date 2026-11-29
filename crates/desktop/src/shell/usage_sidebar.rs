//! The usage sidebar's action: reading one account again on demand (ACC-15). The readings come back through the service's
//! events.

use gpui::Context;
use massorca_protocol::methods::usage::UsageParams;

use super::Shell;

impl Shell {
    /// Reads one account's usage again. The service answers with its readings, which the store takes as it does an event.
    pub(super) fn refresh_usage(&mut self, kind: String, account: String, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |_, _| {
            let _ = service
                .usage_refresh(UsageParams {
                    kind: Some(kind),
                    account: Some(account),
                })
                .await;
        })
        .detach();
    }
}
