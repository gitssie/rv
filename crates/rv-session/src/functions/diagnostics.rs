//! Console diagnostics contain operation metadata, never request/result payloads.
use super::{native_bool, FunctionEvent, service_error_code, uncertain_result};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct OperationLog {
    last: Value,
    completed: std::collections::VecDeque<Value>,
}

fn details(record: &Value) -> Value {
    json!({
        "operation_id": record["operation_id"].as_str(),
        "method": record["method"].as_str(),
        "status": record["status"].as_str(),
        "phase": record["progress"]["phase"].as_str(),
        "stage": record["result"]["stage"].as_str()
            .or_else(|| record["error"]["stage"].as_str())
            .or_else(|| record["progress"]["stage"].as_str()),
        "outcome": record["result"]["outcome"].as_str(),
        "error_domain": record["error"]["domain"].as_str(),
        "error_code": record["error"]["code"].as_i64().map(Value::from)
            .or_else(|| record["error"]["code"].as_str().map(Value::from)),
        "service_error_code": service_error_code(record),
        "outcome_unknown": native_bool(&record["error"]["outcome_unknown"]),
        "reason": record["error"]["reason"].as_str()
            .or_else(|| record["result"]["reason"].as_str()),
        "message": record["error"]["message"].as_str(),
        "source_domain": record["error"]["source_domain"].as_str(),
        "source_code": record["error"]["source_code"].as_i64(),
        "native_domain": record["error"]["native_domain"].as_str(),
        "native_code": record["error"]["native_code"].as_i64(),
        "native_completion_received": native_bool(&record["error"]["native_completion_received"]),
        "posix_code": record["error"]["posix_code"].as_i64(),
        "state_may_be_partial": native_bool(&record["error"]["state_may_be_partial"]),
        "archive_may_be_partial": native_bool(&record["error"]["archive_may_be_partial"]),
    })
}

impl OperationLog {
    pub(super) fn record(&mut self, action: &str, event: &FunctionEvent) {
        match event {
            FunctionEvent::State { task, record } if matches!(task, 31 | 32) => {
                let next = details(record);
                if record["status"] == "completed" && self.completed.contains(&next) {
                    return;
                }
                let changed = self.last != next;
                self.last = next;
                if record["status"] == "completed" {
                    if self.completed.len() == 64 {
                        self.completed.pop_front();
                    }
                    self.completed.push_back(self.last.clone());
                    if record.get("error").is_some() || uncertain_result(*task, record) {
                        tracing::error!(action, details = %self.last, "ZXTouch operation failed");
                    } else {
                        tracing::info!(action, details = %self.last, "ZXTouch operation completed");
                    }
                    self.last = Value::Null;
                } else if changed {
                    tracing::info!(action, details = %self.last, "ZXTouch operation stage");
                }
            }
            FunctionEvent::Error(message) | FunctionEvent::Uncertain(message) => {
                tracing::error!(action, details = %self.last, message = %message,
                    outcome_unknown = matches!(event, FunctionEvent::Uncertain(_)),
                    "ZXTouch request failed");
                self.last = Value::Null;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Console(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Console {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn native_failure_and_transport_interruption_are_written_to_console() {
        let console = Console::default();
        let writer = console.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut log = OperationLog::default();
            log.record(
                "app-delete",
                &FunctionEvent::State {
                    task: 32,
                    record: json!({
                        "operation_id":"delete-1", "method":"delete", "status":"completed",
                        "error":{"domain":"TVAppStateServices","code":2,"posix_code":13},
                        "result":{"token":"do-not-log"}
                    }),
                },
            );
            log.record(
                "app-switch",
                &FunctionEvent::State {
                    task: 32,
                    record: json!({
                        "operation_id":"switch-2", "method":"switch", "status":"running",
                        "progress":{"phase":"restore", "stage":"copy"}
                    }),
                },
            );
            log.record(
                "app-switch",
                &FunctionEvent::Uncertain("手机 HTTP 回复中断".into()),
            );
        });
        let output = String::from_utf8(console.0.lock().unwrap().clone()).unwrap();
        assert!(output.contains("ERROR"));
        assert!(output.contains("delete-1") && output.contains("TVAppStateServices"));
        assert!(output.contains("switch-2") && output.contains("restore"));
        assert!(output.contains("手机 HTTP 回复中断"));
        assert!(!output.contains("do-not-log"));
    }

    #[test]
    fn apple_login_failure_is_logged_without_credentials() {
        let console = Console::default();
        let writer = console.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            OperationLog::default().record("store-login", &FunctionEvent::State {
                task: 31,
                record: json!({"operation_id":"store-failure-1", "method":"signInAppStore",
                    "status":"completed", "result":{"stage":"store_authentication", "AKPassword":"secret-pet"},
                    "params":{"password":"secret-password"},
                    "error":{"domain":"org.trollvnc.apple", "code":8,
                        "message":"App Store authentication failed (response type 1; native SSServerErrorDomain/-5000)."}}),
            });
        });
        let output = String::from_utf8(console.0.lock().unwrap().clone()).unwrap();
        assert!(output.contains("store-failure-1") && output.contains("store_authentication"));
        assert!(output.contains("SSServerErrorDomain/-5000"));
        assert!(!output.contains("secret-"));
    }

    #[test]
    fn repeated_terminal_queries_log_once_and_keep_result_reason() {
        let console = Console::default();
        let writer = console.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut log = OperationLog::default();
            let event = FunctionEvent::State {
                task: 31,
                record: json!({
                    "operation_id":"terminal-query", "method":"signInAppStore", "status":"completed",
                    "result":{"outcome":"unknown", "stage":"review_submit", "reason":"missing_details"},
                    "error":{"domain":"org.trollvnc.apple", "code":6}
                }),
            };
            log.record("store-login", &event);
            log.record("store-login", &event);
        });
        let output = String::from_utf8(console.0.lock().unwrap().clone()).unwrap();
        assert_eq!(output.matches("ZXTouch operation failed").count(), 1);
        assert!(output.contains("review_submit") && output.contains("missing_details"));
    }

    #[test]
    fn error_diagnostics_keep_correlation_and_cause_without_payloads() {
        let record = json!({"operation_id":"op-1","method":"delete","status":"completed",
            "progress":{"phase":"delete","stage":"files","secret":"hidden-progress"},
            "error":{"domain":"TVAppStateServices","code":2,"error_code":"snapshot_busy","reason":"store_busy","posix_code":13,
                "archive_may_be_partial":true,"message":"Cannot remove selected archive","token":"hidden-token"},
            "params":{"password":"hidden-password"},"result":{"access_token":"hidden-result"}});
        let safe = details(&record);
        assert_eq!(safe["operation_id"], "op-1");
        assert_eq!(safe["error_code"], 2);
        assert_eq!(safe["service_error_code"], "snapshot_busy");
        assert_eq!(safe["message"], "Cannot remove selected archive");
        assert_eq!(safe["posix_code"], 13);
        assert_eq!(safe["archive_may_be_partial"], true);
        assert!(!safe.to_string().contains("hidden-"));
    }
}
