//! An optional HTTP front end for the builder, so compiling can happen on a different machine
//! (a locked-down VM or container) than the one running Chalk.
//!
//! `POST /build` with `Authorization: Bearer <token>` and a `BuildRequest` JSON body returns a
//! `BuildResponse`. Each request is built by the same OS-sandboxed driver as a local build. The
//! service holds no Chalk credentials: it only ever sees application source.

use std::io::Read;
use std::sync::Arc;

use tiny_http::{Header, Method, Response, Server};

use crate::launcher::LocalBuilder;
use crate::protocol::{BuildRequest, BuildResponse};

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn run(addr: &str, token: &str, builder: LocalBuilder) -> Result<(), String> {
    if token.len() < 24 {
        return Err("the builder token must be at least 24 characters".into());
    }
    let server = Server::http(addr).map_err(|e| format!("could not listen on {addr}: {e}"))?;
    eprintln!("chalk-sandbox: builder listening on http://{addr}");
    let builder = Arc::new(builder);
    let token = Arc::new(token.to_string());
    // One build at a time per worker; a small pool keeps a slow compile from blocking others.
    let server = Arc::new(server);
    let mut workers = Vec::new();
    for _ in 0..2 {
        let server = server.clone();
        let builder = builder.clone();
        let token = token.clone();
        workers.push(std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let authorized = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .map(|h| h.value.as_str().to_string())
                    .is_some_and(|v| {
                        v.strip_prefix("Bearer ")
                            .is_some_and(|t| constant_time_eq(t.as_bytes(), token.as_bytes()))
                    });
                if !authorized {
                    let _ = req.respond(Response::from_string("unauthorized").with_status_code(401));
                    continue;
                }
                if req.method() != &Method::Post || req.url() != "/build" {
                    let _ = req.respond(Response::from_string("not found").with_status_code(404));
                    continue;
                }
                let mut body = Vec::new();
                if req.as_reader().take(512 * 1024).read_to_end(&mut body).is_err() {
                    let _ = req.respond(Response::from_string("bad request").with_status_code(400));
                    continue;
                }
                let response = match serde_json::from_slice::<BuildRequest>(&body) {
                    Ok(r) => builder.build(r),
                    Err(e) => BuildResponse::failure(format!("bad request: {e}")),
                };
                let json = serde_json::to_string(&response).unwrap_or_else(|_| "{\"ok\":false}".into());
                let header = Header::from_bytes("Content-Type", "application/json").expect("valid header");
                let _ = req.respond(Response::from_string(json).with_header(header));
            }
        }));
    }
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}
