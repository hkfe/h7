//! The problems service (error codes spec 9.1): what an error code means,
//! for `h7 explain`, `/explain` and every window. It answers from the
//! registry (`h7_errors::global()`), its old names (`RENAMED`), the codes
//! that are gone (`RETIRED`) and a layer of plugin codes, which the plugin
//! host fills (error codes spec 8.4; empty until then).

use std::sync::Arc;

use h7_errors::{ErrorSpec, Retired, global, renamed, retired};
use h7_services_api::errors::ProblemsError;
use h7_services_api::pb::problems as p;
use h7_services_api::problem::{
    class_to_wire, fixer_to_wire, retry_to_wire, severity_to_wire, show_to_wire,
};
use h7_services_api::problems::{self, ProblemsService};
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted};

/// H7's own owner: its codes are `h7/<name>`.
pub const H7: &str = "h7";

/// The codes of loaded plugins (error codes spec 8.4).
pub trait PluginCodes: Send + Sync {
    /// The code `<plugin>/<name>`, if a loaded plugin declares it.
    fn explain(&self, code: &str) -> Option<p::CodeInfo>;

    /// Every code of the plugin `owner`, or of every plugin when unset.
    fn list(&self, owner: Option<&str>) -> Vec<p::CodeInfo>;
}

/// No plugin codes.
pub struct NoPluginCodes;

impl PluginCodes for NoPluginCodes {
    fn explain(&self, _code: &str) -> Option<p::CodeInfo> {
        None
    }

    fn list(&self, _owner: Option<&str>) -> Vec<p::CodeInfo> {
        Vec::new()
    }
}

/// The `problems` service.
pub struct Problems {
    plugins: Arc<dyn PluginCodes>,
}

impl Default for Problems {
    fn default() -> Problems {
        Problems::new()
    }
}

impl Problems {
    pub fn new() -> Problems {
        Problems {
            plugins: Arc::new(NoPluginCodes),
        }
    }

    /// The same service, answering for loaded plugins' codes too.
    pub fn with_plugins(mut self, plugins: Arc<dyn PluginCodes>) -> Problems {
        self.plugins = plugins;
        self
    }

    /// What `explain` answers for `code`; a bare name is an `h7/` code.
    pub fn explain_code(&self, code: &str) -> Result<p::CodeInfo, ProblemsError> {
        let asked = code.trim();
        let full = if asked.contains('/') {
            asked.to_string()
        } else {
            format!("{H7}/{asked}")
        };
        if let Some(spec) = global().by_text(&full).filter(|s| s.code.as_str() == full) {
            return Ok(info(spec));
        }
        // An old name, after its alias ends too: the new code's info.
        if let Some(r) = renamed(&full)
            && let Some(spec) = global().get(r.new)
        {
            return Ok(p::CodeInfo {
                renamed_to: Some(r.new.as_str().to_string()),
                ..info(spec)
            });
        }
        if let Some(r) = retired(&full) {
            return Ok(retired_info(r));
        }
        if !full.starts_with("h7/")
            && let Some(found) = self.plugins.explain(&full)
        {
            return Ok(found);
        }
        Err(ProblemsError::ProblemsUnknownCode {
            code: asked.to_string(),
        })
    }

    /// What `list` answers: H7's codes for `h7`, one plugin's for its
    /// name, every code when unset; sorted by code.
    pub fn list_codes(&self, owner: Option<&str>) -> Vec<p::CodeInfo> {
        let owner = owner.map(str::trim).filter(|o| !o.is_empty());
        let mut out: Vec<p::CodeInfo> = Vec::new();
        if matches!(owner, None | Some(H7)) {
            out.extend(global().iter().map(info));
        }
        match owner {
            Some(H7) => {}
            other => out.extend(self.plugins.list(other)),
        }
        out.sort_by(|a, b| a.code.cmp(&b.code));
        out
    }
}

/// Everything the registry knows about one code.
pub fn info(spec: &ErrorSpec) -> p::CodeInfo {
    p::CodeInfo {
        code: spec.code.as_str().to_string(),
        area: spec.area.to_string(),
        title: spec.title.to_string(),
        message: spec.message.to_string(),
        next: spec.next.to_string(),
        fix: spec.fix.to_string(),
        doc: spec.doc.to_string(),
        class: class_to_wire(spec.class) as i32,
        severity: severity_to_wire(spec.severity) as i32,
        fixer: fixer_to_wire(spec.fixer) as i32,
        retry: retry_to_wire(spec.retry) as i32,
        show: show_to_wire(spec.show) as i32,
        fields: spec.fields.iter().map(|f| f.to_string()).collect(),
        since: spec.since.to_string(),
        deprecated: spec.deprecated.map(str::to_string),
        replaces: spec.replaces.iter().map(|r| r.to_string()).collect(),
        renamed_to: None,
        link: spec.link.map(|l| l.as_str().to_string()),
        caller_fault: spec.caller_fault,
        retired: None,
    }
}

/// A retired code: the release that removed it, its one-line doc, and
/// what to use instead. Its class keys are its replacement's, if any.
fn retired_info(r: &Retired) -> p::CodeInfo {
    let instead = r.replaced_by.and_then(|c| global().get(c));
    let base = instead.map(info).unwrap_or_default();
    p::CodeInfo {
        code: r.code.to_string(),
        area: String::new(),
        title: format!("Retired in {}", r.release),
        message: String::new(),
        next: r
            .replaced_by
            .map(|c| format!("use {c} instead"))
            .unwrap_or_default(),
        fix: String::new(),
        doc: r.doc.to_string(),
        fields: Vec::new(),
        since: String::new(),
        deprecated: None,
        replaces: Vec::new(),
        renamed_to: None,
        link: None,
        caller_fault: false,
        retired: Some(r.release.to_string()),
        ..base
    }
}

impl ProblemsService<CallCtx> for Problems {
    fn explain<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: p::ExplainRequest,
    ) -> rt::BoxFuture<'a, Result<p::ExplainReply, ProblemsError>> {
        Box::pin(async move {
            let info = self.explain_code(&req.code)?;
            Ok(p::ExplainReply { info: Some(info) })
        })
    }

    fn list<'a>(
        &'a self,
        _ctx: &'a CallCtx,
        req: p::ListRequest,
    ) -> rt::BoxFuture<'a, Result<p::ListReply, ProblemsError>> {
        Box::pin(async move {
            Ok(p::ListReply {
                codes: self.list_codes(req.owner.as_deref()),
            })
        })
    }
}

impl Hosted for Problems {
    fn key(&self) -> &'static str {
        "problems"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        problems::dispatch(self, ctx, method, args)
    }
}
