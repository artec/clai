use super::{ImBackend, ServeArgs};
use crate::TrustedProjectApplication;

pub(super) fn serve_wechat_credentials(
    trusted: &TrustedProjectApplication,
    args: &ServeArgs,
) -> Result<Option<crate::im::ilink::Credentials>, String> {
    if !matches!(args.im, Some(ImBackend::Wechat)) {
        return Ok(None);
    }
    trusted
        .wechat_binding()
        .map_err(|error| error.to_string())?
        .credentials
        .map(Some)
        .ok_or_else(|| {
            "WeChat IM is not configured yet; complete QR binding before starting with `--im wechat`"
                .to_owned()
        })
}

pub(super) fn serve_feishu_credentials(
    trusted: &TrustedProjectApplication,
    args: &ServeArgs,
) -> Result<Option<crate::im::feishu::Credentials>, crate::i18n::PresentedText> {
    if matches!(args.im, Some(backend) if backend != ImBackend::Feishu) {
        return Ok(None);
    }
    let snapshot = trusted
        .feishu_binding()
        .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
    if matches!(args.im, Some(ImBackend::Feishu)) {
        let credentials = snapshot.credentials.ok_or_else(|| {
            crate::i18n::PresentedText::from(crate::i18n::UiMessage::new("serve.feishu_unbound"))
        })?;
        trusted
            .set_feishu_receiving(true)
            .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
        return Ok(Some(credentials));
    }
    if !trusted
        .feishu_receiving()
        .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?
    {
        return Ok(None);
    }
    Ok(snapshot.credentials)
}

pub(super) fn serve_telegram_credentials(
    trusted: &TrustedProjectApplication,
    args: &ServeArgs,
) -> Result<Option<crate::im::telegram::Credentials>, crate::i18n::PresentedText> {
    if matches!(args.im, Some(backend) if backend != ImBackend::Telegram) {
        return Ok(None);
    }
    let snapshot = trusted
        .telegram_binding()
        .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
    if matches!(args.im, Some(ImBackend::Telegram)) {
        let credentials = snapshot.credentials.ok_or_else(|| {
            crate::i18n::PresentedText::from(crate::i18n::UiMessage::new("serve.telegram_unbound"))
        })?;
        trusted
            .set_telegram_receiving(true)
            .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
        return Ok(Some(credentials));
    }
    if !trusted
        .telegram_receiving()
        .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?
    {
        return Ok(None);
    }
    Ok(snapshot.credentials)
}

/// 判定本次 `serve` / 共享 Host 启动是否自动挂载 ATLink 反向拨号长连接。
pub(super) fn serve_atlink_enabled(
    trusted: &TrustedProjectApplication,
    args: &ServeArgs,
) -> Result<bool, crate::i18n::PresentedText> {
    if matches!(args.im, Some(backend) if backend != ImBackend::Atlink) {
        return Ok(false);
    }
    let status = trusted
        .atlink_status()
        .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
    if matches!(args.im, Some(ImBackend::Atlink)) {
        if !status.bound {
            return Err(crate::i18n::PresentedText::from(
                crate::i18n::UiMessage::new("serve.atlink_unbound"),
            ));
        }
        trusted
            .set_atlink_receiving(true)
            .map_err(|error| crate::i18n::PresentedText::from(error.presentation()))?;
        return Ok(true);
    }
    Ok(status.bound && status.receiving)
}
