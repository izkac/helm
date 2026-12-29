use super::*;
use percent_encoding::percent_decode_str;
use reqwest::{
    blocking::{Client, RequestBuilder, Response},
    redirect::Policy,
    Method, Url,
};
use roxmltree::{Document, ParsingOptions};

pub(super) struct WebDavProvider {
    client: Client,
    origin: Url,
    options: RemoteOptions,
}
fn malformed() -> VfsError {
    invalid("Invalid WebDAV multistatus response")
}
pub(super) fn refusal(status: u16, path: &str, host: &str, port: u16) -> VfsError {
    let path = path.to_owned();
    match status {
        401 => VfsError::AuthenticationFailed {
            host: host.to_owned(),
            port,
        },
        403 => VfsError::AccessDenied { path },
        404 => VfsError::NotFound { path },
        405 | 501 => VfsError::Unsupported {
            op: "WebDAV method",
        },
        409 => invalid("WebDAV resource conflict. Check the destination folder."),
        412 => VfsError::AlreadyExists { path },
        _ => VfsError::Io {
            message: format!("WebDAV request refused ({status})"),
        },
    }
}
impl WebDavProvider {
    pub(super) fn new(o: RemoteOptions) -> Result<Self> {
        let secure = o.protocol == RemoteProtocol::WebDav;
        let mut origin = Url::parse(if secure {
            "https://localhost/"
        } else {
            "http://localhost/"
        })
        .map_err(|_| invalid("Invalid WebDAV URL"))?;
        if let Ok(ip) = o.host.parse() {
            origin
                .set_ip_host(ip)
                .map_err(|_| invalid("Invalid IP address"))?
        } else {
            origin
                .set_host(Some(&o.host))
                .map_err(|_| invalid("Invalid WebDAV host"))?;
        }
        origin
            .set_port(Some(o.port))
            .map_err(|_| invalid("Invalid WebDAV port"))?;
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .https_only(secure)
            .connect_timeout(TIMEOUT)
            .timeout(TIMEOUT)
            .no_proxy();
        if let Some(cert) = &o.trusted_cert {
            builder = builder.tls_certs_merge([reqwest::Certificate::from_der(cert)
                .map_err(|_| invalid("Invalid trust anchor"))?]);
        }
        let client = builder
            .build()
            .map_err(|_| invalid("Cannot initialize WebDAV client"))?;
        Ok(Self {
            client,
            origin,
            options: o,
        })
    }
    fn url(&self, path: &str) -> Result<Url> {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .map_err(|_| invalid("Invalid WebDAV base"))?
            .clear()
            .extend(path.split('/').skip(1));
        Ok(url)
    }
    fn request(&self, verb: &str, path: &str) -> Result<RequestBuilder> {
        let method = Method::from_bytes(verb.as_bytes()).map_err(|_| invalid("Invalid method"))?;
        let req = self.client.request(method, self.url(path)?);
        let o = &self.options;
        Ok(if o.bearer {
            req.bearer_auth(&o.password)
        } else {
            req.basic_auth(&o.username, Some(&o.password))
        })
    }
    fn send(&self, path: &str, req: RequestBuilder, allowed: &[u16]) -> Result<Response> {
        let o = &self.options;
        let response = req.send().map_err(|e| {
            if e.is_connect() && o.protocol == RemoteProtocol::WebDav {
                VfsError::Tls {
                    host: o.host.clone(),
                    port: o.port,
                }
            } else {
                VfsError::Io {
                    message: "WebDAV request failed".into(),
                }
            }
        })?;
        let code = response.status().as_u16();
        if !allowed.contains(&code) {
            return Err(refusal(code, path, &o.host, o.port));
        }
        Ok(response)
    }
    fn properties(&self, path: &str, depth: &str) -> Result<(Metadata, Vec<DirEntry>)> {
        let request = |target: &str| -> Result<RequestBuilder> {
            Ok(self.request("PROPFIND", target)?
                .header("Depth", depth)
                .header("Content-Type", "application/xml; charset=utf-8")
                .body("<propfind xmlns='DAV:'><prop><resourcetype/><getcontentlength/><getlastmodified/></prop></propfind>"))
        };
        let mut response = self.send(path, request(path)?, &[207, 301, 308])?;
        let mut url = self.url(path)?;
        if response.status().is_redirection() {
            // Only replay a read to our own precomputed collection URL. Never
            // forward credentials to an arbitrary redirect target.
            let collection = format!("{path}/");
            let expected = self.url(&collection)?;
            let target = response
                .headers()
                .get("Location")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| url.join(s).ok());
            if path.ends_with('/') || target.as_ref() != Some(&expected) {
                return Err(invalid("Unexpected WebDAV collection redirect"));
            }
            response = self.send(&collection, request(&collection)?, &[207])?;
            url = expected;
        }
        parse(&bounded(response)?, &url)
    }
}

fn decoded(path: &str) -> Result<Vec<String>> {
    path.trim_end_matches('/')
        .split('/')
        .skip(1)
        .map(|s| {
            let name = percent_decode_str(s)
                .decode_utf8()
                .map_err(|_| malformed())?;
            if !valid_segment(&name) {
                return Err(malformed());
            }
            Ok(name.into_owned())
        })
        .collect()
}
pub(super) fn parse(text: &str, url: &Url) -> Result<(Metadata, Vec<DirEntry>)> {
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 250_000,
            ..Default::default()
        },
    )
    .map_err(|_| malformed())?;
    let root = doc.root_element();
    if !root.has_tag_name(("DAV:", "multistatus")) {
        return Err(malformed());
    }
    let base = decoded(url.path())?;
    let mut own = None;
    let mut rows = Vec::new();
    for response in root
        .children()
        .filter(|n| n.has_tag_name(("DAV:", "response")))
    {
        let href = response
            .children()
            .find(|n| n.has_tag_name(("DAV:", "href")))
            .and_then(|n| n.text())
            .ok_or_else(malformed)?;
        let target = url.join(href).map_err(|_| malformed())?;
        if target.origin() != url.origin()
            || target.query().is_some()
            || target.fragment().is_some()
            || !target.username().is_empty()
            || target.password().is_some()
        {
            return Err(malformed());
        }
        let parts = decoded(target.path())?;
        let tail = parts.strip_prefix(base.as_slice()).ok_or_else(malformed)?;
        if tail.len() > 1 {
            continue; // Ignore deeper descendants from servers that over-deliver.
        }
        let name = parts.last().map_or("", String::as_str);
        let mut dir = None;
        let mut size = 0;
        let mut mtime = None;
        for group in response
            .children()
            .filter(|n| n.has_tag_name(("DAV:", "propstat")))
        {
            let status = group
                .children()
                .find(|n| n.has_tag_name(("DAV:", "status")))
                .and_then(|n| n.text())
                .and_then(|s| s.split_whitespace().nth(1));
            if status != Some("200") {
                continue;
            }
            let prop = group
                .children()
                .find(|n| n.has_tag_name(("DAV:", "prop")))
                .ok_or_else(malformed)?;
            for node in prop
                .children()
                .filter(|n| n.tag_name().namespace() == Some("DAV:"))
            {
                match node.tag_name().name() {
                    "resourcetype" => {
                        dir = Some(
                            node.children()
                                .any(|n| n.has_tag_name(("DAV:", "collection"))),
                        )
                    }
                    "getcontentlength" => {
                        size = node
                            .text()
                            .unwrap_or("0")
                            .trim()
                            .parse()
                            .map_err(|_| malformed())?
                    }
                    "getlastmodified" => {
                        mtime = node
                            .text()
                            .and_then(|s| chrono::DateTime::parse_from_rfc2822(s).ok())
                            .map(|d| d.timestamp())
                    }
                    _ => {}
                }
            }
        }
        let metadata = meta(name, dir.ok_or_else(malformed)?, size, mtime);
        match tail {
            [] if own.is_none() => own = Some(metadata),
            [_] => rows.push(DirEntry {
                name: name.into(),
                metadata,
            }),
            _ => return Err(malformed()),
        }
    }
    Ok((own.ok_or_else(malformed)?, rows))
}
impl Transport for WebDavProvider {
    fn list(&self, path: &str) -> Result<Vec<DirEntry>> {
        let (info, rows) = self.properties(path, "1")?;
        if !info.is_dir() {
            return Err(VfsError::NotADirectory { path: path.into() });
        }
        Ok(rows)
    }
    fn stat(&self, path: &str) -> Result<Metadata> {
        Ok(self.properties(path, "0")?.0)
    }
    fn open(&self, path: &str, offset: u64) -> Result<Stream> {
        let req = self.request("GET", path)?;
        if offset == 0 {
            return Ok(Box::new(self.send(path, req, &[200])?));
        }
        let response = self.send(
            path,
            req.header("Range", format!("bytes={offset}-")),
            &[206],
        )?;
        if !response
            .headers()
            .get("Content-Range")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with(&format!("bytes {offset}-")))
        {
            return Err(invalid("Server did not resume at the requested offset"));
        }
        Ok(Box::new(response))
    }
    fn put(&self, path: &str, file: File) -> Result<()> {
        self.send(
            path,
            self.request("PUT", path)?
                .header("If-None-Match", "*")
                .body(file),
            &[200, 201, 204],
        )?;
        Ok(())
    }
    fn mkdir(&self, path: &str) -> Result<()> {
        self.send(path, self.request("MKCOL", path)?, &[201])?;
        Ok(())
    }
    fn remove(&self, path: &str, _: bool) -> Result<()> {
        self.send(path, self.request("DELETE", path)?, &[200, 204])?;
        Ok(())
    }
    fn rename(&self, from: &str, to: &str, overwrite: bool) -> Result<()> {
        self.send(
            from,
            self.request("MOVE", from)?
                .header("Destination", self.url(to)?.as_str())
                .header("Overwrite", if overwrite { "T" } else { "F" }),
            &[201, 204],
        )?;
        Ok(())
    }
}
