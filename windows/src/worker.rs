use crate::{
    capture::{self, now_us},
    link::{self, Link},
};
use anyhow::{Context, Result, bail};
use micdeck_core::Control;
use std::{net::SocketAddr, path::PathBuf, time::Duration};
use tokio::{
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender},
        watch,
    },
    time::{Instant, sleep, sleep_until},
};

pub enum Action {
    Start(u64, String),
    Mute,
    Retry,
    Quit,
}

#[derive(Clone, Debug)]
pub enum State {
    Connecting,
    Offline(String),
    Muted(u64, String),
    Live,
}

type Ui = UnboundedSender<State>;

pub async fn run(
    dir: PathBuf,
    addr: SocketAddr,
    mut actions: UnboundedReceiver<Action>,
    ui: Ui,
    mut reconnect: watch::Receiver<bool>,
) -> Result<()> {
    let ep = link::endpoint(&dir, addr)?;
    let mut generation = 0;
    loop {
        if generation > 0 {
            ui.send(State::Connecting)?;
        }
        let connect = Link::connect(&ep, addr);
        tokio::pin!(connect);
        let result = loop {
            tokio::select! {
                r=&mut connect => break r,
                a=actions.recv()=> if matches!(a,None|Some(Action::Quit)){return Ok(())}
            }
        };
        generation += 1;
        let error = match result {
            Ok(mut link) => {
                let result = connected(&mut link, generation, &mut actions, &ui).await;
                link.conn.close(0u32.into(), b"disconnect");
                match result {
                    Ok(()) => return Ok(()),
                    Err(e) => e,
                }
            }
            Err(e) => e,
        };
        ui.send(State::Offline(format!("未连接 · {error}")))?;
        let delay = sleep(Duration::from_secs(2));
        tokio::pin!(delay);
        loop {
            tokio::select! {
                _=&mut delay, if *reconnect.borrow() =>break,
                r=reconnect.changed()=>if r.is_err(){return Ok(())},
                a=actions.recv()=> match a {
                    None|Some(Action::Quit)=>return Ok(()),
                    Some(Action::Retry)=>break,
                    _=>{}
                }
            }
        }
    }
}

async fn connected(
    link: &mut Link,
    generation: u64,
    actions: &mut UnboundedReceiver<Action>,
    ui: &Ui,
) -> Result<()> {
    let mut session = 0;
    let mut muted = "已连接 · 静音".to_owned();
    loop {
        ui.send(State::Muted(generation, muted.clone()))?;
        let id = tokio::select! {
            biased;
            e=link.conn.closed()=>bail!("{e}"),
            a=actions.recv()=> match a {
                None|Some(Action::Quit)=>return link.command(Control::Bye).await,
                Some(Action::Start(g,id)) if g==generation=>id,
                _=>continue,
            }
        };
        session += 1;
        link.command(Control::Start(session)).await?;
        // The stream and its bounded queue are dropped before Mute or any network retry.
        let outcome = transmit(link, &id, session, actions, ui).await;
        if let Err(e) = &outcome {
            eprintln!("capture: {e:#}");
        }
        link.command(Control::Mute).await?;
        muted = match outcome {
            Ok(true) => return link.command(Control::Bye).await,
            Ok(false) => "已连接 · 静音".to_owned(),
            Err(e) => format!("停麦 · {e}"),
        };
    }
}

async fn transmit(
    link: &Link,
    id: &str,
    session: u64,
    actions: &mut UnboundedReceiver<Action>,
    ui: &Ui,
) -> Result<bool> {
    let mut cap = capture::start(id, session)?;
    ui.send(State::Live)?;
    let mut deadline = Instant::now() + Duration::from_secs(1);
    loop {
        tokio::select! {
            biased;
            e=link.conn.closed()=>bail!("{e}"),
            action=actions.recv()=>match action {
                None|Some(Action::Quit)=>return Ok(true),
                Some(Action::Mute)=>return Ok(false),
                _=>continue,
            },
            err=cap.errors.recv()=>bail!("麦克风异常，请检查设备 · {}",err.unwrap_or_default()),
            _=sleep_until(deadline)=>bail!("麦克风无响应，请检查设备"),
            f=cap.frames.recv()=>{
                let frame=f.context("麦克风已断开")?;
                if now_us().saturating_sub(frame.captured_us)<=100_000 {
                    link.send(frame)?;
                    deadline=Instant::now()+Duration::from_millis(500);
                }
            }
        }
    }
}
