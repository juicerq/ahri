use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::export::futures_core::Stream;
use zbus::message::Type;
use zbus::{Connection, DynamicType, MatchRule, MessageStream, OwnedObjectPath};

use crate::Msg;

const COMPONENT: &str = "ahri";
const COMPONENT_NAME: &str = "Ahri";
const META: i32 = 0x1000_0000;
const SHIFT: i32 = 0x0200_0000;
const KEY_R: i32 = 0x52;
const KEY_S: i32 = 0x53;
const SET_PRESENT: u32 = 2;
const IS_DEFAULT: u32 = 8;
const TAKEOVER_FROM: &str = "org.kde.spectacle.desktop";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Screenshot,
    Record,
}

const ACTIONS: [(Action, &str, &str, i32); 2] = [
    (
        Action::Screenshot,
        "screenshot",
        "Capturar região",
        META | SHIFT | KEY_S,
    ),
    (Action::Record, "record", "Gravar região", META | KEY_R),
];

pub fn spawn(tx: Sender<Msg>) {
    std::thread::spawn(move || {
        let error = match zbus::block_on(run(&tx)) {
            Ok(()) => "kglobalaccel stopped sending shortcuts".to_string(),
            Err(e) => e.to_string(),
        };
        eprintln!("ahri: shortcuts: {error}");
        let _ = tx.send(Msg::Fatal(format!("shortcuts: {error}")));
    });
}

async fn run(tx: &Sender<Msg>) -> zbus::Result<()> {
    let conn = Connection::session().await?;

    for (_, name, friendly, key) in ACTIONS {
        if let Some(problem) = register(&conn, name, friendly, key).await? {
            let _ = tx.send(Msg::Notify("Atalho do Ahri indisponível".into(), problem));
        }
    }

    let path: OwnedObjectPath = call(&conn, "getComponent", &(COMPONENT,)).await?.body().deserialize()?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.kde.kglobalaccel.Component")
        .member("globalShortcutPressed")
        .path(path)
        .build()?;

    let mut stream = MessageStream::for_match_rule(rule, &conn, None).await?;
    while let Some(msg) = std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)).await {
        let msg = msg?;
        let Ok((component, name, _ts)) = msg.body().deserialize::<(String, String, i64)>() else {
            continue;
        };
        if component != COMPONENT {
            continue;
        }
        if let Some((action, ..)) = ACTIONS.iter().find(|(_, n, ..)| *n == name)
            && tx.send(Msg::Shortcut(*action)).is_err()
        {
            break;
        }
    }
    Ok(())
}

async fn register(conn: &Connection, name: &str, friendly: &str, key: i32) -> zbus::Result<Option<String>> {
    let id = vec![COMPONENT, name, COMPONENT_NAME, friendly];
    call(conn, "doRegister", &(&id,)).await?;
    call(conn, "setShortcut", &(&id, vec![key], IS_DEFAULT)).await?;

    let active: Vec<i32> = call(conn, "setShortcut", &(&id, vec![key], SET_PRESENT))
        .await?
        .body()
        .deserialize()?;
    if active.is_empty() {
        eprintln!("ahri: {friendly} has no shortcut");
        return Ok(None);
    }
    if active != [key] {
        eprintln!("ahri: {friendly} uses the shortcut chosen in System Settings");
    }

    let mut taken = None;
    for k in active {
        let mut owner = owner_of(conn, k).await?;
        for _ in 0..4 {
            if k != key || owner.first().map(String::as_str) != Some(TAKEOVER_FROM) {
                break;
            }
            let keys: Vec<i32> = call(conn, "shortcut", &(&owner,)).await?.body().deserialize()?;
            let keep: Vec<i32> = keys.into_iter().filter(|other| *other != key).collect();
            eprintln!("ahri: taking {friendly} shortcut from {}", owner.join("/"));
            call(conn, "setForeignShortcut", &(&owner, keep)).await?;
            owner = owner_of(conn, k).await?;
        }
        if owner.first().is_some_and(|c| c != COMPONENT) {
            let app = owner
                .get(2)
                .filter(|n| !n.is_empty())
                .or(owner.first())
                .cloned()
                .unwrap_or_default();
            let who = match owner.get(3).filter(|n| !n.is_empty() && **n != app) {
                Some(action) => format!("\"{action}\" ({app})"),
                None => format!("\"{app}\""),
            };
            eprintln!("ahri: {friendly} shortcut is bound to {}", owner.join("/"));
            taken.get_or_insert(format!(
                "{friendly}: a tecla já é usada por {who}. Escolha outra em Configurações do Sistema → Atalhos → Ahri."
            ));
        }
    }
    Ok(taken)
}

async fn owner_of(conn: &Connection, key: i32) -> zbus::Result<Vec<String>> {
    call(conn, "action", &(key,)).await?.body().deserialize()
}

async fn call<B>(conn: &Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: zbus::export::serde::Serialize + DynamicType,
{
    conn.call_method(
        Some("org.kde.kglobalaccel"),
        "/kglobalaccel",
        Some("org.kde.KGlobalAccel"),
        method,
        body,
    )
    .await
}
