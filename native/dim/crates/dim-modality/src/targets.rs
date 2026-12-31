use crate::{OcrLookup, Reason, catalog_category, engine::Shared, evaluate};
use dim_agent_capabilities::host::{CancelledFn, call_until_cancelled};
use dim_agent_capabilities::methods::RpcError;
use dim_agent_types::ModelId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetRequest {
    pub category: String,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TargetReply {
    Resolved { target: ModelId },
    Unavailable { reasons: Vec<Reason> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum TargetError {
    InvalidParams { message: String },
    ModalityUnknownOperation { message: String },
    ModalityFailed { message: String },
    OperationInterrupted { message: String },
    ServiceReloading { message: String },
}

impl TargetError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidParams { .. } => "invalid_params",
            Self::ModalityUnknownOperation { .. } => "modality_unknown_operation",
            Self::ModalityFailed { .. } => "modality_failed",
            Self::OperationInterrupted { .. } => "operation_interrupted",
            Self::ServiceReloading { .. } => "service_reloading",
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::InvalidParams { message }
            | Self::ModalityUnknownOperation { message }
            | Self::ModalityFailed { message }
            | Self::OperationInterrupted { message }
            | Self::ServiceReloading { message } => message,
        }
    }
}

impl std::fmt::Display for TargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for TargetError {}

impl From<RpcError> for TargetError {
    fn from(error: RpcError) -> Self {
        let code = error
            .data
            .as_ref()
            .map(|data| data.app_error.as_str())
            .unwrap_or("");
        let message = error.message;
        match code {
            "invalid_params" => Self::InvalidParams { message },
            "modality_unknown_operation" => Self::ModalityUnknownOperation { message },
            "operation_interrupted" => Self::OperationInterrupted { message },
            "service_reloading" => Self::ServiceReloading { message },
            _ => Self::ModalityFailed { message },
        }
    }
}

#[derive(Clone)]
pub struct ModalityTargets {
    shared: Arc<Shared>,
}

impl ModalityTargets {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    async fn resolve_inner(
        &self,
        request: TargetRequest,
        cancel: CancellationToken,
    ) -> Result<TargetReply, TargetError> {
        if self.shared.stop.is_cancelled() {
            return Err(RpcError::reloading().into());
        }
        if cancel.is_cancelled() {
            return Err(RpcError::interrupted().into());
        }
        let category = catalog_category(&request.category)
            .ok_or_else(|| crate::unknown_operation("Unknown modality category"))?;
        let row = category
            .rows
            .iter()
            .find(|row| row.operation == request.operation)
            .ok_or_else(|| crate::unknown_operation("Unknown modality operation"))?;
        let cancel = cancel.child_token();
        let _dropped = cancel.clone().drop_guard();
        let (_, evaluation) = tokio::select! {
            biased;
            _ = self.shared.stop.cancelled() => return Err(RpcError::reloading().into()),
            _ = cancel.cancelled() => return Err(RpcError::interrupted().into()),
            result = evaluate(
                &self.shared.settings,
                &self.shared.model,
                &self.shared.ctx,
                self.shared.ocr_helper.as_deref(),
                &cancel,
                if category.name == "ocr" { OcrLookup::Read } else { OcrLookup::Skip },
            ) => result?,
        };
        let snapshot = evaluation.operation(category.name, row);
        if let Some(model) = request.model {
            match snapshot.options.iter().find(|option| {
                option.model() == (model.provider_id.as_str(), model.model_id.as_str())
            }) {
                Some(option) if option.available => {
                    if snapshot.available {
                        return Ok(TargetReply::Resolved { target: model });
                    }
                }
                Some(option) => {
                    return Ok(TargetReply::Unavailable {
                        reasons: vec![
                            option
                                .reason
                                .clone()
                                .expect("unavailable options carry their reason"),
                        ],
                    });
                }
                None => {
                    return Ok(TargetReply::Unavailable {
                        reasons: vec![evaluation.unavailable_reason(
                            &model,
                            category.name,
                            row.operation,
                            &row.id(category.name),
                        )],
                    });
                }
            }
        } else if let Some(default) = &snapshot.default
            && !default.available
        {
            return Ok(TargetReply::Unavailable {
                reasons: vec![
                    default
                        .reason
                        .clone()
                        .expect("unavailable defaults have a reason"),
                ],
            });
        } else if snapshot.available {
            let effective = snapshot
                .effective
                .expect("available operations resolve a target");
            return Ok(TargetReply::Resolved {
                target: ModelId {
                    provider_id: effective.provider_id,
                    model_id: effective.model_id,
                },
            });
        }
        Ok(TargetReply::Unavailable {
            reasons: snapshot.reasons,
        })
    }
}

#[rutis::service(name = "modalityTargets")]
impl ModalityTargets {
    pub async fn resolve(
        &self,
        request: TargetRequest,
        cancelled: CancelledFn,
    ) -> Result<TargetReply, TargetError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.resolve_inner(request, cancel),
        )
        .await
    }
}
