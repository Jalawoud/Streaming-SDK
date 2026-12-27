//! Source identity is bound by the host to this instance. The borrowing
//! window is exactly the v1 prepare or event callback.
use super::*;

pub(super) struct HostService<'a> {
    pub peer: &'a Peer,
    pub grants: &'a [Grant],
}

impl vs::Service for HostService<'_> {
    fn invoke(&self, req: vs::Request<'_>, output: &mut [u8]) -> vs::Reply<usize> {
        crate::portable::authorize(self.grants, req)?;
        let name = format!(
            "session.service/{}/{}/{}",
            req.interface_id, req.major, req.operation
        );
        let reply = self.peer.invoke(&name, req.data).map_err(|_| {
            vs::Error::new(
                vs::Status::Failed,
                "The granted service did not return a reply",
                "The host operation could not be confirmed",
            )
        })?;
        let Some(bytes) = output.get_mut(..reply.len()) else {
            return Err(vs::Error::new(
                vs::Status::Limit,
                "Service result exceeded capacity",
                "No partial result is available",
            ));
        };
        bytes.copy_from_slice(&reply);
        Ok(vs::Completion::fulfilled(reply.len()))
    }
}

pub(super) fn request(
    peer: &Peer,
    method: &str,
    input: &[u8],
    services: vs::Services<'_>,
) -> Result<Vec<u8>> {
    if !services.available() {
        return peer.invoke(method, input);
    }
    peer.invoke_scoped(method, input, |name, data| {
        let mut fields = name.split('/');
        let (Some(interface), Some(major), Some(operation), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(Error::invalid("expected interface/major/operation"));
        };
        let version = major.parse::<u32>().map_err(Error::invalid)?;
        if version.to_string() != major {
            return Err(Error::invalid("non-canonical version"));
        }
        let request = vs::Request::new(interface, version, operation, data);
        let mut out = vec![0; 1 << 20];
        let response = services
            .invoke(request, &mut out)
            .map_err(|error| match error.status {
                vs::Status::Denied | vs::Status::Unsupported => Error::unsupported(),
                vs::Status::Invalid | vs::Status::Limit => Error::invalid(error),
                _ => Error::failed(error),
            })?;
        out.truncate(response.value);
        Ok(out)
    })
}

impl Session {
    pub(super) fn dispatch<T>(
        &mut self,
        callback: impl FnOnce(&mut Listener, Option<&dyn vs::Service>, &mut Decision) -> T,
    ) -> Result<Completion<T>> {
        let listener = self.listener.as_mut().ok_or_else(Error::unsupported)?;
        let service = if self.config.services.is_empty() {
            None
        } else {
            Some(HostService {
                peer: self.filters.peer.as_ref().ok_or_else(Error::unsupported)?,
                grants: &self.config.services,
            })
        };
        Ok(Completion::run(|d| {
            callback(listener, service.as_ref().map(|f| f as &dyn vs::Service), d)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[test]
    fn borrowed_service_is_bound_to_grant_and_outer_call() {
        let granted = Arc::new(AtomicUsize::new(0));
        let count = granted.clone();
        let peer = Peer::new(move |method, body| match method {
            "session.prepare" | "session.event" => {
                for denied in [
                    "preferences/1/get",
                    "settings/2/get",
                    "settings/1/put",
                    "settings/01/get",
                ] {
                    if service(denied, b"").is_ok() {
                        return Err(Error::failed("grant mismatch"));
                    }
                }
                let reply = service("settings/1/get", &[2, 0, 1])?;
                if reply != [3, 0, 2] {
                    return Err(Error::failed("wrong response"));
                }
                let output = if method == "session.prepare" {
                    serde_json::json!({})
                } else {
                    serde_json::Value::Null
                };
                json(
                    serde_json::json!({"result":{"Ok":output},"decision":{"disposition":"Fulfilled"}}),
                )
            }
            "session.service/settings/1/get" => {
                if body != [2, 0, 1] || service("settings/1/get", b"nested").is_ok() {
                    return Err(Error::failed("nested capability leak"));
                }
                count.fetch_add(1, Ordering::Relaxed);
                Ok(vec![3, 0, 2])
            }
            _ => Err(Error::unsupported()),
        });
        let mut e = open(
            br#"{"services":[{"interface":"settings","major":1,"operation":"get"}]}"#,
            Some(peer),
        )
        .unwrap();
        let info = super::super::tests::INFO;
        let event = json(SessionEvent {
            phase: host::session::Phase::Activated,
            stream: parse(info).unwrap(),
        })
        .unwrap();
        for (method, data) in [("prepare", info), ("event", &event[..])] {
            let reply: serde_json::Value = parse(&e.call(method, data).unwrap()).unwrap();
            assert_eq!(reply["decision"]["disposition"], "Fulfilled");
            assert!(service("settings/1/get", &[]).is_err());
        }
        assert_eq!(granted.load(Ordering::Relaxed), 2);
    }
}
