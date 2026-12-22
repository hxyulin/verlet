use crate::{
    AnalysisQuery, Applied, Capture, Command, Error, History, HistoryQuery, Listing, MAX_REPLY,
    Message, Output, Query, Reply, Report, ShareId, Signals, TIMEOUT, VERSION, internal, invalid,
    local, read_line, timeout, unavailable, version,
};
use std::{collections::HashSet, io};
use tokio::{io::AsyncWriteExt, task::JoinSet, time::timeout as within};
use uuid::Uuid;

/// Discover active desktop processes afresh for each operation.
#[derive(Debug, Clone, Copy, Default)]
pub struct Client;

impl Client {
    /// Send one parameter request. After a lost Apply reply, query its status.
    pub async fn parameter(
        &self,
        share_id: ShareId,
        request: crate::ParameterAction,
    ) -> Result<crate::ParameterReply, Error> {
        use crate::{ParameterAction as A, ParameterResult as R};
        let Output::Parameter(reply) = self
            .request(
                share_id,
                Query::Parameter {
                    share_id,
                    request: request.clone(),
                },
            )
            .await?
        else {
            return Err(invalid());
        };
        let matches = match (request, &reply.parameter) {
            (A::PreviewSet { set }, R::SetPreview(p)) => {
                p.rows.len() == set.parameters.len()
                    && p.rows
                        .iter()
                        .zip(&set.parameters)
                        .all(|(row, requested)| row.proposed == *requested)
            }
            (A::RestoreSet { .. }, R::SetPreview(_)) => true,
            (A::ApplySet { plan_id, .. }, R::SetStatus(s)) => plan_id == s.attempt_id,
            (A::SetStatus { attempt_id } | A::CancelSet { attempt_id }, R::SetStatus(s)) => {
                attempt_id == s.attempt_id
            }
            (A::List {}, R::List { .. }) => true,
            (A::Read { id }, R::Read { descriptor, .. }) => id == descriptor.id,
            (A::Apply { id, edit_id, .. }, R::Status(s)) => id == s.id && edit_id == s.edit_id,
            (A::Status { edit_id }, R::Status(s)) => edit_id == s.edit_id,
            _ => false,
        };
        if matches && reply.share_id == share_id {
            Ok(*reply)
        } else {
            Err(invalid())
        }
    }

    pub async fn list(&self) -> Result<Listing, Error> {
        within(TIMEOUT, discover(None))
            .await
            .map_err(|_| timeout())?
            .map(|(listing, _)| listing)
    }

    pub async fn snapshot(
        &self,
        share_id: ShareId,
        chart_id: Option<usize>,
    ) -> Result<Capture, Error> {
        let result = self
            .request(share_id, Query::Snapshot { share_id, chart_id })
            .await?;
        let scope = chart_id.map_or(crate::Scope::Full, |chart_id| crate::Scope::Chart {
            chart_id,
        });
        match result {
            Output::Snapshot(c) if c.share_id == share_id && c.scope == scope => Ok(*c),
            _ => Err(invalid()),
        }
    }

    /// Request a bounded slice of the original visible trace, even after a seek.
    pub async fn history(&self, query: HistoryQuery) -> Result<History, Error> {
        let result = self
            .request(query.share_id, Query::History(query.clone()))
            .await?;
        match result {
            Output::History(h)
                if h.share_id == query.share_id
                    && h.capture_id == query.capture_id
                    && h.chart_id == query.chart_id
                    && h.key == query.key
                    && h.returned == h.events.len()
                    && h.returned <= query.limit =>
            {
                Ok(h)
            }
            _ => Err(invalid()),
        }
    }

    /// Analyze the full captured interval, independent of history paging.
    pub async fn analyze(&self, q: AnalysisQuery) -> Result<Report, Error> {
        match self.request(q.share_id, Query::Analyze(q.clone())).await? {
            Output::Analysis(r)
                if r.share_id == q.share_id
                    && r.capture_id == q.capture_id
                    && r.chart_id == q.chart_id
                    && r.key == q.key
                    && q.start_us.is_none_or(|t| t == r.start_us)
                    && q.end_us.is_none_or(|t| t == r.end_us) =>
            {
                Ok(*r)
            }
            _ => Err(invalid()),
        }
    }

    pub async fn signals(
        &self,
        share_id: ShareId,
        search: Option<String>,
        offset: usize,
    ) -> Result<Signals, Error> {
        match self
            .request(
                share_id,
                Query::Signals {
                    share_id,
                    search,
                    offset,
                },
            )
            .await?
        {
            Output::Signals(s) if s.share_id == share_id => Ok(s),
            _ => Err(invalid()),
        }
    }

    /// Send a single command. Never retry an edit automatically after a lost reply.
    pub async fn control(&self, share_id: ShareId, command: Command) -> Result<Applied, Error> {
        match self
            .request(
                share_id,
                Query::Control {
                    share_id,
                    command: command.clone(),
                },
            )
            .await?
        {
            Output::Applied(a) if a.share_id == share_id && a.command == command => Ok(a),
            _ => Err(invalid()),
        }
    }

    async fn request(&self, share_id: ShareId, query: Query) -> Result<Output, Error> {
        within(TIMEOUT, async {
            let (_, instance) = discover(Some(share_id)).await?;
            call(instance.ok_or_else(unavailable)?, query)
                .await?
                .ok_or_else(unavailable)
        })
        .await
        .map_err(|_| timeout())?
    }
}

async fn discover(target: Option<ShareId>) -> Result<(Listing, Option<Uuid>), Error> {
    let mut ids = local::instances().map_err(internal)?;
    ids.sort_unstable();
    let mut listing = Listing::default();
    let mut seen = HashSet::new();
    let mut instance = None;
    let mut pending = JoinSet::new();
    let mut ids = ids.into_iter();
    let deadline = tokio::time::Instant::now() + TIMEOUT / 2;
    loop {
        while pending.len() < 8 {
            let Some(id) = ids.next() else { break };
            pending.spawn(async move { (id, call(id, Query::List {}).await) });
        }
        let Ok(next) = tokio::time::timeout_at(deadline, pending.join_next()).await else {
            listing.partial = true;
            break;
        };
        let Some(next) = next else { break };
        match next {
            Ok((id, Ok(Some(Output::List(part))))) => {
                listing.partial |= part.partial;
                for view in part.views {
                    if Some(view.share_id) == target {
                        instance = Some(id)
                    }
                    if !seen.insert(view.share_id) {
                        return Err(invalid());
                    }
                    listing.views.push(view);
                }
            }
            Ok((_, Ok(None))) => (),
            _ => listing.partial = true,
        }
    }
    listing.views.sort_by_key(|v| v.share_id.0);
    if target.is_some() && instance.is_none() && listing.partial {
        return Err(timeout());
    }
    Ok((listing, instance))
}

async fn call(id: Uuid, query: Query) -> Result<Option<Output>, Error> {
    let mut stream = match local::connect(id).await {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(internal(e)),
    };
    let mut message = serde_json::to_vec(&Message {
        protocol: VERSION.into(),
        query,
    })
    .map_err(|_| invalid())?;
    message.push(b'\n');
    if message.len() > crate::MAX_REQUEST {
        return Err(Error::new(
            crate::Code::TooLarge,
            "Inspection request exceeds 16 KiB",
        ));
    }
    stream
        .write_all(&message)
        .await
        .map_err(|_| unavailable())?;
    let bytes = read_line(&mut stream, MAX_REPLY).await?;
    let reply: Reply = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if reply.protocol != VERSION {
        return Err(version());
    }
    match (reply.ok, reply.result, reply.error) {
        (true, Some(o), None) => Ok(Some(o)),
        (false, None, Some(e)) => Err(e),
        _ => Err(invalid()),
    }
}
