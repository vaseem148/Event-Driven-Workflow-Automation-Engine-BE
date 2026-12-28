//! A line to the browser on which the server can speak first. The key travels in the header, not in the address, so it does
//! not end up in anybody's log.

use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    http::{HeaderName, header},
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures_util::stream::unfold;
use tokio::sync::broadcast::error::RecvError;

use crate::{door::Pass, office::Office};

/// Whoever has lost the key hears nothing more, also not on a line that is open already.
async fn belongs(office: &Arc<Office>, device: i64) -> bool {
    let sql = "SELECT EXISTS (SELECT 1 FROM devices WHERE id = ?1)";
    office.read(move |c| Ok(c.query_row(sql, [device], |r| r.get(0))?)).await.unwrap_or(false)
}

pub async fn live(pass: Pass) -> impl IntoResponse {
    let (office, me) = (pass.office, pass.device);
    let line = unfold((office.line.news.subscribe(), office), move |(mut news, office)| async move {
        // A page that is open is somebody who looks. Without news, look up from time to time.
        let next = tokio::time::timeout(Duration::from_secs(20), news.recv()).await;
        office.touch();
        let event = match next {
            Err(_) => Event::default().comment("still here"),
            Ok(Ok(n)) if n.contains(r#"{"what":"devices"}"#) && !belongs(&office, me).await => return None,
            Ok(Ok(n)) => Event::default().data(n),
            Ok(Err(RecvError::Lagged(_))) if !belongs(&office, me).await => return None,
            // Too slow to hear everything: the page asks for all of it again.
            Ok(Err(RecvError::Lagged(_))) => Event::default().data(r#"{"all":[{"what":"all"}]}"#),
            Ok(Err(RecvError::Closed)) => return None,
        };
        Some((Ok::<_, Infallible>(event), (news, office)))
    });
    // Proxies must not collect the lines.
    let direct = [(header::CACHE_CONTROL, "no-cache"), (HeaderName::from_static("x-accel-buffering"), "no")];
    (direct, Sse::new(line).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}
