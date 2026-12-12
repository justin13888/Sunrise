//! `[observability]`: OpenTelemetry trace export, and the dedicated `/metrics`
//! listener.
//!
//! Its own module, like `limits`, because it is one table with its own value
//! type, defaults, refusals and tests, and none of the rest of the config reads
//! it. Pure, as `model` is: the exporter itself is built by the binary from
//! [`ServerConfig::trace_export`] once a runtime exists to send on.

use serde::{Deserialize, Serialize};

use super::ServerConfig;

/// `[observability]`: where traces go and how many, and where `/metrics` is
/// scraped from when the main listener is not loopback.
///
/// Its two halves are switched on by their own keys: `endpoint` turns trace
/// export on, and `metrics_listen` starts the dedicated metrics listener.
/// There is no `enabled` key, because a table that names a collector and does
/// not send to it is a configuration nobody reading it would expect. A table
/// that names neither is refused: it would do nothing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ObservabilityConfig {
    /// The collector's OTLP/HTTP traces URL, used verbatim, so it normally
    /// ends in `/v1/traces`: `http://127.0.0.1:4318/v1/traces` for a local
    /// collector. `http://` or `https://`. Unset, no trace is exported.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// The address of a second listener that serves `GET /metrics` and
    /// nothing else, such as `"0.0.0.0:9464"` for a Kubernetes pod that
    /// Prometheus scrapes on the pod IP. Unset, there is no second listener,
    /// and `/metrics` is served on the main listener only when that is
    /// loopback. It must not be the main `[server] listen` address.
    ///
    /// It carries no authentication, like `/metrics` on a loopback main
    /// listener: only the scraper may reach it, which is the network's job
    /// (a pod port no Service or route exposes, or a network policy).
    #[serde(default)]
    pub metrics_listen: Option<String>,
    /// The fraction of traces sampled, from `0.0` to `1.0`. It is also the
    /// cap: a client's `traceparent` can ask for less and never for more.
    #[serde(default = "default_sample_ratio")]
    pub sample_ratio: f64,
    /// `service.name` on every exported span.
    #[serde(default = "default_service_name")]
    pub service_name: String,
    /// `deployment.environment.name` on every exported span, such as
    /// `"production"` or `"staging"`. Unset, the attribute is left off.
    #[serde(default)]
    pub deployment: Option<String>,
}

/// Why an `[observability]` table was refused at startup.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ObservabilityError {
    /// A table with neither `endpoint` nor `metrics_listen`, which would
    /// turn nothing on.
    #[error(
        "[observability] sets neither endpoint nor metrics_listen, so it turns nothing on; \
         set endpoint to export traces, metrics_listen to serve /metrics, or remove the table"
    )]
    NothingEnabled,
    /// A `metrics_listen` that is the main listener's address: two listeners
    /// cannot bind one address, and `/metrics` on the main listener is what
    /// the separate one exists to avoid.
    #[error(
        "[observability] metrics_listen {metrics_listen:?} is the [server] listen address \
         {listen:?}; give the metrics listener its own port"
    )]
    MetricsListenIsListen {
        /// The `metrics_listen` written.
        metrics_listen: String,
        /// The main listener's address.
        listen: String,
    },
    /// An `endpoint` the exporter cannot send to.
    #[error(
        "[observability] endpoint {0:?} is not an http:// or https:// URL with a host \
         (e.g. http://127.0.0.1:4318/v1/traces)"
    )]
    BadEndpoint(String),
    /// A `sample_ratio` that is not a fraction.
    #[error("[observability] sample_ratio {0} is not between 0.0 and 1.0")]
    BadSampleRatio(String),
    /// An empty `service_name`.
    #[error("[observability] service_name is empty; leave it unset for \"sunrise-server\"")]
    EmptyServiceName,
}

/// 1%: what `docs/06-server/observability.md` §Tracing names for production.
/// A staging relay that wants every trace sets `1.0`.
const fn default_sample_ratio() -> f64 {
    0.01
}

fn default_service_name() -> String {
    "sunrise-server".into()
}

impl ObservabilityConfig {
    /// Refuse a table that turns nothing on, a metrics listener on the main
    /// listener's address (`listen`), a table the exporter cannot be built
    /// from, or one that would sample a fraction that is not one.
    ///
    /// # Errors
    /// The first [`ObservabilityError`] the table earns.
    pub fn validate(&self, listen: &str) -> Result<(), ObservabilityError> {
        if self.endpoint.is_none() && self.metrics_listen.is_none() {
            return Err(ObservabilityError::NothingEnabled);
        }
        if let Some(metrics_listen) = &self.metrics_listen {
            if same_address(metrics_listen, listen) {
                return Err(ObservabilityError::MetricsListenIsListen {
                    metrics_listen: metrics_listen.clone(),
                    listen: listen.to_owned(),
                });
            }
        }
        if let Some(endpoint) = &self.endpoint {
            let collector = endpoint.parse::<kynos::http::Uri>().is_ok_and(|uri| {
                matches!(uri.scheme_str(), Some("http" | "https")) && uri.authority().is_some()
            });
            if !collector {
                return Err(ObservabilityError::BadEndpoint(endpoint.clone()));
            }
        }
        // `contains` is false for NaN, so a NaN ratio is refused here too.
        if !(0.0..=1.0).contains(&self.sample_ratio) {
            return Err(ObservabilityError::BadSampleRatio(
                self.sample_ratio.to_string(),
            ));
        }
        if self.service_name.trim().is_empty() {
            return Err(ObservabilityError::EmptyServiceName);
        }
        Ok(())
    }
}

/// Whether two listener addresses name the same socket, so the second bind
/// would fail or land on the first one's port.
///
/// The same text is the same address. Two that parse as socket addresses
/// are the same where their ports match (a port of `0` is the kernel's choice
/// and never collides) and their hosts match or either is the unspecified
/// address, which already holds the port on every interface.
fn same_address(a: &str, b: &str) -> bool {
    if a.trim().eq_ignore_ascii_case(b.trim()) {
        return true;
    }
    match (
        a.trim().parse::<std::net::SocketAddr>(),
        b.trim().parse::<std::net::SocketAddr>(),
    ) {
        (Ok(a), Ok(b)) => {
            a.port() != 0
                && a.port() == b.port()
                && (a.ip() == b.ip() || a.ip().is_unspecified() || b.ip().is_unspecified())
        }
        _ => false,
    }
}

impl ServerConfig {
    /// What the trace exporter is built from, or `None` without an
    /// `[observability] endpoint`. `commit` is the build's, which the config
    /// cannot know.
    #[must_use]
    pub fn trace_export(&self, commit: &str) -> Option<sunrise_telemetry::ExportConfig> {
        let obs = self.observability.as_ref()?;
        obs.endpoint
            .as_ref()
            .map(|endpoint| sunrise_telemetry::ExportConfig {
                endpoint: endpoint.clone(),
                sample_ratio: obs.sample_ratio,
                service_name: obs.service_name.clone(),
                deployment: obs.deployment.clone(),
                version: self.server_app_v.clone(),
                commit: commit.to_owned(),
            })
    }

    /// The `[observability] metrics_listen` address, or `None` when no
    /// dedicated metrics listener is configured.
    #[must_use]
    pub fn metrics_listen(&self) -> Option<&str> {
        self.observability
            .as_ref()
            .and_then(|obs| obs.metrics_listen.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigError, FileConfig};

    fn observability(endpoint: &str) -> ObservabilityConfig {
        ObservabilityConfig {
            endpoint: Some(endpoint.into()),
            metrics_listen: None,
            sample_ratio: default_sample_ratio(),
            service_name: default_service_name(),
            deployment: None,
        }
    }

    fn refusal(obs: ObservabilityConfig) -> Result<(), ConfigError> {
        ServerConfig {
            observability: Some(obs),
            ..ServerConfig::default()
        }
        .validate(true)
    }

    #[test]
    fn tracing_is_off_unless_the_table_is_written() {
        let c = ServerConfig::default();
        assert!(c.observability.is_none());
        assert!(c.trace_export("abc").is_none());
    }

    fn metrics_only(metrics_listen: &str) -> ObservabilityConfig {
        ObservabilityConfig {
            endpoint: None,
            metrics_listen: Some(metrics_listen.into()),
            ..observability("http://unused/v1/traces")
        }
    }

    /// `metrics_listen` alone is a whole table: it opens the listener and
    /// exports no trace.
    #[test]
    fn a_metrics_listener_alone_exports_no_trace() {
        let c = ServerConfig {
            observability: Some(metrics_only("127.0.0.1:9464")),
            ..ServerConfig::default()
        };
        assert_eq!(c.validate(true), Ok(()));
        assert_eq!(c.metrics_listen(), Some("127.0.0.1:9464"));
        assert!(c.trace_export("abc").is_none());
        assert!(ServerConfig::default().metrics_listen().is_none());
    }

    /// The main listener is `127.0.0.1:8443` by default; every spelling of
    /// that socket is refused, and any other port is not.
    #[test]
    fn a_metrics_listener_on_the_main_address_is_refused() {
        for same in ["127.0.0.1:8443", " 127.0.0.1:8443", "0.0.0.0:8443"] {
            assert_eq!(
                refusal(metrics_only(same)),
                Err(ConfigError::Observability(
                    ObservabilityError::MetricsListenIsListen {
                        metrics_listen: same.into(),
                        listen: "127.0.0.1:8443".into(),
                    }
                )),
                "{same:?}"
            );
        }
        for other in ["127.0.0.1:9464", "127.0.0.2:9464", "127.0.0.1:0"] {
            assert_eq!(refusal(metrics_only(other)), Ok(()), "{other:?}");
        }
        // The main listener on every interface holds its port everywhere.
        let wide = ServerConfig {
            bind: "0.0.0.0:8443".into(),
            observability: Some(metrics_only("10.0.0.5:8443")),
            ..ServerConfig::default()
        };
        assert!(matches!(
            wide.validate(false),
            Err(ConfigError::Observability(
                ObservabilityError::MetricsListenIsListen { .. }
            ))
        ));
        let pod = ServerConfig {
            bind: "0.0.0.0:8443".into(),
            observability: Some(metrics_only("0.0.0.0:9464")),
            ..ServerConfig::default()
        };
        assert_eq!(pod.validate(false), Ok(()));
        // Hostnames are compared as written.
        let named = ServerConfig {
            bind: "localhost:8443".into(),
            observability: Some(metrics_only("LOCALHOST:8443")),
            ..ServerConfig::default()
        };
        assert!(named.validate(true).is_err());
    }

    #[test]
    fn a_collector_endpoint_must_be_an_http_url_with_a_host() {
        for good in [
            "http://127.0.0.1:4318/v1/traces",
            "https://otel.example/v1/traces",
        ] {
            assert_eq!(refusal(observability(good)), Ok(()), "{good}");
        }
        for bad in ["127.0.0.1:4318", "grpc://collector:4317", "/v1/traces", ""] {
            assert_eq!(
                refusal(observability(bad)),
                Err(ConfigError::Observability(ObservabilityError::BadEndpoint(
                    bad.into()
                ))),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_sample_ratio_outside_the_unit_interval_is_refused() {
        let at = |sample_ratio| ObservabilityConfig {
            sample_ratio,
            ..observability("http://127.0.0.1:4318/v1/traces")
        };
        for ratio in [0.0, 0.01, 1.0] {
            assert_eq!(refusal(at(ratio)), Ok(()), "{ratio}");
        }
        for ratio in [-0.1, 1.5, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(
                    refusal(at(ratio)),
                    Err(ConfigError::Observability(
                        ObservabilityError::BadSampleRatio(_)
                    ))
                ),
                "{ratio}"
            );
        }
    }

    #[test]
    fn an_empty_service_name_is_refused() {
        let obs = ObservabilityConfig {
            service_name: "  ".into(),
            ..observability("http://127.0.0.1:4318/v1/traces")
        };
        assert_eq!(
            refusal(obs),
            Err(ConfigError::Observability(
                ObservabilityError::EmptyServiceName
            ))
        );
    }

    /// The exporter's resource takes the server's own version and the build's
    /// commit, and nothing else from the config but what the table names.
    #[test]
    fn the_trace_export_carries_the_tables_values_and_the_build_identity() {
        let c = ServerConfig {
            observability: Some(ObservabilityConfig {
                deployment: Some("staging".into()),
                sample_ratio: 1.0,
                ..observability("http://127.0.0.1:4318/v1/traces")
            }),
            ..ServerConfig::default()
        };
        let export = c.trace_export("abc1234").expect("configured");
        assert_eq!(export.endpoint, "http://127.0.0.1:4318/v1/traces");
        assert!((export.sample_ratio - 1.0).abs() < f64::EPSILON);
        assert_eq!(export.service_name, "sunrise-server");
        assert_eq!(export.deployment.as_deref(), Some("staging"));
        assert_eq!(export.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(export.commit, "abc1234");
    }

    /// `[observability]` was one of the refused tables until tracing was
    /// built. Written, it needs only `endpoint`; a misspelled key is refused
    /// like every other table's.
    #[test]
    fn the_table_is_read_from_a_file_with_its_defaults() {
        let cfg = FileConfig::parse(
            "[observability]\nendpoint = \"http://127.0.0.1:4318/v1/traces\"",
            "t.toml",
        )
        .unwrap()
        .apply(ServerConfig::default());
        let obs = cfg.observability.as_ref().expect("the table is applied");
        assert_eq!(obs, &observability("http://127.0.0.1:4318/v1/traces"));
        assert!(cfg.validate(true).is_ok());

        let full = FileConfig::parse(
            "[observability]\nendpoint = \"https://otel.example/v1/traces\"\n\
             sample_ratio = 1.0\nservice_name = \"relay\"\ndeployment = \"staging\"",
            "t.toml",
        )
        .unwrap()
        .apply(ServerConfig::default());
        let obs = full.observability.as_ref().expect("applied");
        assert!((obs.sample_ratio - 1.0).abs() < f64::EPSILON);
        assert_eq!(obs.service_name, "relay");
        assert_eq!(obs.deployment.as_deref(), Some("staging"));
        assert!(obs.metrics_listen.is_none());

        let scraped = FileConfig::parse(
            "[server]\nlisten = \"0.0.0.0:8443\"\n\
             [observability]\nmetrics_listen = \"0.0.0.0:9464\"",
            "t.toml",
        )
        .unwrap()
        .apply(ServerConfig::default());
        assert_eq!(scraped.metrics_listen(), Some("0.0.0.0:9464"));
        assert!(scraped.trace_export("abc").is_none());
        assert!(scraped.validate(false).is_ok());

        // Neither half named: parsed, then refused, naming both keys.
        let idle = FileConfig::parse("[observability]\nsample_ratio = 0.5", "t.toml")
            .unwrap()
            .apply(ServerConfig::default());
        assert!(idle.trace_export("abc").is_none());
        let refused = idle.validate(true).unwrap_err();
        assert_eq!(
            refused,
            ConfigError::Observability(ObservabilityError::NothingEnabled)
        );
        let refused = refused.to_string();
        assert!(
            refused.contains("endpoint") && refused.contains("metrics_listen"),
            "{refused}"
        );
        let unknown = FileConfig::parse(
            "[observability]\nendpoint = \"http://c/v1/traces\"\nsampling = 0.5",
            "t.toml",
        )
        .unwrap_err();
        assert!(unknown.to_string().contains("sampling"), "{unknown}");
        assert!(
            FileConfig::parse("", "t.toml")
                .unwrap()
                .apply(ServerConfig::default())
                .observability
                .is_none(),
            "absent, there is no tracing"
        );
    }
}
