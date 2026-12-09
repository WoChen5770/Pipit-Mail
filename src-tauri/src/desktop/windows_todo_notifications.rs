use pipit_core::todos::DeliveryFailure;
use tauri::AppHandle;
use windows::{
    core::{IInspectable, HSTRING},
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager},
};

pub(super) fn send(
    app: &AppHandle,
    title: &str,
    body: &str,
    todo_id: &str,
) -> Result<(), DeliveryFailure> {
    let result = (|| -> windows::core::Result<_> {
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
            &app.config().identifier,
        ))?;
        if notifier.Setting()? != NotificationSetting::Enabled {
            return Ok(Err(DeliveryFailure::Denied));
        }
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(
            r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#,
        ))?;
        let text = xml.GetElementsByTagName(&HSTRING::from("text"))?;
        // Set text nodes separately so mail-derived task titles stay plain text.
        text.Item(0)?.SetInnerText(&HSTRING::from(title))?;
        text.Item(1)?.SetInnerText(&HSTRING::from(body))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        let handle = app.clone();
        let id = todo_id.to_owned();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, _| {
                super::open_todo_from_notification(&handle, id.clone());
                Ok(())
            },
        ))?;
        if let Err(error) = notifier.Show(&toast) {
            if notifier
                .Setting()
                .is_ok_and(|value| value != NotificationSetting::Enabled)
            {
                return Ok(Err(DeliveryFailure::Denied));
            }
            return Err(error);
        }
        Ok(Ok(()))
    })();
    result.unwrap_or_else(|error| {
        eprintln!("Windows todo reminder failed: {error}");
        Err(DeliveryFailure::Failed)
    })
}
