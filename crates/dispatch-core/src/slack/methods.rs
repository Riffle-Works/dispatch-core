//! `slack.*`: setting the gateway up, changing it, and how it stands.

use kernel::Kernel;
use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::config::{self, Channel, Config, Workspace};
use super::rest::{Failed, Whose};
use super::{live, locked, made, socket, stop, web};
use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// Replies `slack.status` shows.
const SHOWN: u32 = 10;
/// What the bot token must be allowed; either of a pair will do, the second
/// for private channels.
const NEEDS: &[(&str, &str)] = &[
    ("chat:write", "chat:write"),
    ("channels:history", "groups:history"),
    ("channels:read", "groups:read"),
];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConnectParams {
    project: String,
    /// The Slack app's app-level token (`xapp-…`), with `connections:write`.
    app_token: String,
    /// The channel ids (`C…`) whose messages become triage tasks.
    channels: Vec<String>,
    /// The app's bot token (`xoxb-…`): needed to reply, to name channels
    /// and to read what was posted while this core was away. Without it the
    /// gateway only listens.
    bot_token: Option<String>,
    /// Whether a message's thread hears when its fix merged. True when left
    /// out.
    replies: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    project: Option<String>,
    /// The channel ids (`C…`) to watch from now on.
    channels: Option<Vec<String>>,
    /// Whether a message's thread hears when its fix merged.
    replies: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ChannelsParams {
    /// A bot token to ask with before connecting; the saved one when left
    /// out.
    bot_token: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoParams {}

/// The channels a bot is in.
#[derive(Debug, Serialize, JsonSchema)]
struct InChannels {
    workspace: Workspace,
    channels: Vec<Channel>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Status {
    connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    channels: Vec<String>,
    /// How the connection stands, as it last said.
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<Workspace>,
    /// Slack's names for the channels it was asked about.
    names: Vec<Channel>,
    /// Whether it has a bot token, so it can reply.
    can_reply: bool,
    /// Whether a message's thread hears when its fix merged.
    replies: bool,
    /// The latest replies, newest first.
    replied: Vec<made::Reply>,
    /// What is wrong with taking messages, until it is mended.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

fn status(kernel: &Kernel, board: &Board) -> Result<Status, RpcError> {
    let config = config::read(&board.links.secrets())?;
    let replied = kernel.read(|conn| made::replies(conn, SHOWN))?;
    let (state, problem) = live().as_ref().map_or((None, None), |l| {
        (Some(locked(&l.state).clone()), locked(&l.problem).clone())
    });
    let connected = config.is_some();
    let c = config.as_ref();
    Ok(Status {
        connected,
        project: c.map(|c| c.project.clone()),
        workspace: c.and_then(|c| c.workspace.clone()),
        names: c.map(|c| c.names.clone()).unwrap_or_default(),
        can_reply: c.is_some_and(|c| c.bot_token.is_some()),
        replies: c.is_some_and(|c| c.replies && c.bot_token.is_some()),
        channels: config.map(|c| c.channels).unwrap_or_default(),
        state,
        replied,
        problem,
    })
}

/// Refuse a caller who may not manage the project the gateway now feeds.
fn check_current(board: &Board, ctx: &Ctx<'_>) -> Result<(), RpcError> {
    if let Some(current) = config::read(&board.links.secrets())? {
        // A project removed since is nobody's to manage: let it be changed.
        if let Ok(project) = Board::project(ctx, &current.project) {
            crate::methods::caller::check_manage(ctx, &project)?;
        }
    }
    Ok(())
}

/// The project messages are to go to, if this caller may choose it and a
/// message there would wait for a person.
fn feedable(ctx: &Ctx<'_>, key: &str) -> Result<Project, RpcError> {
    let project = Board::project(ctx, key)?;
    crate::methods::caller::check_manage(ctx, &project)?;
    let model = crate::homes::status_model(std::path::Path::new(&project.path))?;
    super::intake::intake_status(&model).map_err(RpcError::invalid_params)?;
    Ok(project)
}

fn check_ids(channels: &[String]) -> Result<(), RpcError> {
    let id = |c: &String| {
        !c.is_empty() && c.len() <= 32 && c.chars().all(|ch| ch.is_ascii_alphanumeric())
    };
    if channels.is_empty() || !channels.iter().all(id) {
        return Err(RpcError::invalid_params(
            "name the channels by their Slack ids (`C…`)",
        ));
    }
    Ok(())
}

fn asked(failed: &Failed) -> RpcError {
    match failed {
        Failed::Refused(_) => RpcError::invalid_params(failed.words()),
        _ => RpcError::new(ErrorKind::Unavailable, failed.words()),
    }
}

/// What the bot token lacks, by the permission's name.
fn lacking(whose: &Whose) -> Vec<&'static str> {
    let Some(scopes) = &whose.scopes else {
        return Vec::new();
    };
    let has = |s: &str| scopes.iter().any(|x| x == s);
    NEEDS
        .iter()
        .filter(|(one, other)| !has(one) && !has(other))
        .map(|(one, _)| *one)
        .collect()
}

/// Ask Slack about a config's bot token: its workspace and the channels the
/// bot is in. None without a bot token.
fn look(config: &Config) -> Result<Option<InChannels>, RpcError> {
    let Some(slack) = web(config) else {
        return Ok(None);
    };
    let whose = slack.whose().map_err(|e| asked(&e))?;
    let lacks = lacking(&whose);
    if !lacks.is_empty() {
        return Err(RpcError::invalid_params(format!(
            "the bot token may not do everything this needs: add {} under OAuth & Permissions, \
             then install the app again",
            lacks.join(", ")
        )));
    }
    Ok(Some(InChannels {
        channels: slack.channels(&whose).map_err(|e| asked(&e))?,
        workspace: whose.workspace,
    }))
}

/// Set the names of the channels watched, or say which the bot is not in:
/// Slack sends it nothing from those.
fn name(config: &mut Config, found: InChannels) -> Result<(), RpcError> {
    let missing: Vec<&str> = config
        .channels
        .iter()
        .filter(|id| !found.channels.iter().any(|c| c.id == **id))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(RpcError::invalid_params(format!(
            "the bot is not in {}, so Slack would send nothing from there",
            missing.join(", ")
        ))
        .hint("In Slack, open the channel and /invite the app."));
    }
    config.names = found
        .channels
        .into_iter()
        .filter(|c| config.channels.contains(&c.id))
        .collect();
    config.workspace = Some(found.workspace);
    Ok(())
}

fn connect(board: &Board, ctx: &Ctx<'_>, p: ConnectParams) -> Result<Status, RpcError> {
    let project = feedable(ctx, &p.project)?;
    check_current(board, ctx)?;
    if !p.app_token.starts_with("xapp-") {
        return Err(RpcError::invalid_params(
            "Socket Mode needs the app-level token, which starts `xapp-`",
        ));
    }
    if p.bot_token
        .as_ref()
        .is_some_and(|t| !t.starts_with("xoxb-"))
    {
        return Err(RpcError::invalid_params(
            "the bot token starts `xoxb-`: it is under OAuth & Permissions in the Slack app",
        ));
    }
    check_ids(&p.channels)?;
    let mut config = Config {
        app_token: p.app_token.trim().to_owned(),
        bot_token: p.bot_token.map(|t| t.trim().to_owned()),
        project: project.id,
        channels: p.channels,
        names: Vec::new(),
        replies: p.replies.unwrap_or(true),
        workspace: None,
    };
    if let Some(found) = look(&config)? {
        socket::check(&config.app_token).map_err(RpcError::invalid_params)?;
        name(&mut config, found)?;
    }
    save(board, ctx, &config)?;
    status(ctx.kernel, board)
}

/// Keep `config`; the timer starts the connection again with it.
fn save(board: &Board, ctx: &Ctx<'_>, config: &Config) -> Result<(), RpcError> {
    ctx.kernel
        .write(|w| made::unsee_others(w.conn(), &config.channels))?;
    config::write(&board.links.secrets(), config)?;
    stop();
    Ok(())
}

fn set(board: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<Status, RpcError> {
    check_current(board, ctx)?;
    let secrets = board.links.secrets();
    let mut config = config::read(&secrets)?
        .ok_or_else(|| RpcError::conflict("Slack is not connected").hint("Use `slack.connect`."))?;
    if p.replies == Some(true) && config.bot_token.is_none() {
        return Err(RpcError::invalid_params(
            "replying needs the Slack app's bot token: connect again with it",
        ));
    }
    config.replies = p.replies.unwrap_or(config.replies);
    let moved = p.project.is_some() || p.channels.is_some();
    if let Some(key) = &p.project {
        config.project = feedable(ctx, key)?.id;
    }
    if let Some(channels) = p.channels {
        check_ids(&channels)?;
        config.channels = channels;
        if let Some(found) = look(&config)? {
            name(&mut config, found)?;
        }
    }
    if moved {
        save(board, ctx, &config)?;
    } else {
        // Read afresh at every look, so the connection stays up.
        config::write(&secrets, &config)?;
    }
    status(ctx.kernel, board)
}

fn channels(board: &Board, p: ChannelsParams) -> Result<InChannels, RpcError> {
    let config = match p.bot_token {
        Some(token) => Some(Config {
            app_token: String::new(),
            bot_token: Some(token.trim().to_owned()),
            project: String::new(),
            channels: Vec::new(),
            names: Vec::new(),
            replies: false,
            workspace: None,
        }),
        None => config::read(&board.links.secrets())?,
    };
    config
        .as_ref()
        .map(look)
        .transpose()?
        .flatten()
        .ok_or_else(|| RpcError::invalid_params("this needs the Slack app's bot token (`xoxb-…`)"))
}

/// Add this module's methods.
pub fn register(table: &mut MethodTable, board: &Board) {
    table.add_migrations(made::MIGRATIONS);
    let b = board.clone();
    table.add(
        method(
            "slack.connect",
            "Turn messages in Slack channels into triage tasks in a project.\n\nUse a Slack app \
             with Socket Mode on, subscribed to message events, its app-level token and its bot \
             token. The writer's words are fenced as from outside, and no agent starts on them \
             by itself. When the fix for a message merges, its thread hears so once. The tokens \
             are kept in a private file.",
            move |ctx, p: ConnectParams| connect(&b, ctx, p),
        )
        .cli_fills(&["project"]),
    );
    let b = board.clone();
    table.add(method(
        "slack.set",
        "Change which channels are watched, where their messages go, or whether threads hear \
         about merges.\n\nWhat is left out stays as it is.",
        move |ctx, p: SetParams| set(&b, ctx, p),
    ));
    let b = board.clone();
    table.add(method(
        "slack.channels",
        "The Slack channels the app's bot is in: those it can watch.\n\nInvite it to a channel \
         in Slack to add one.",
        move |_, p: ChannelsParams| channels(&b, p),
    ));
    let b = board.clone();
    table.add(method(
        "slack.status",
        "Whether the Slack gateway is set up, how its connection stands, and its latest replies.",
        move |ctx, _: NoParams| status(ctx.kernel, &b),
    ));
    let b = board.clone();
    table.add(method(
        "slack.disconnect",
        "Stop the Slack gateway and forget its tokens.",
        move |ctx, _: NoParams| {
            check_current(&b, ctx)?;
            stop();
            config::remove(&b.links.secrets())?;
            ctx.kernel.write(|w| made::unsee_others(w.conn(), &[]))?;
            status(ctx.kernel, &b)
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_permission_is_named_and_private_channels_count_too() {
        let whose = |scopes: Option<&[&str]>| Whose {
            workspace: Workspace {
                name: "Acme".into(),
                url: "https://acme.slack.com/".into(),
            },
            scopes: scopes.map(|s| s.iter().map(|x| (*x).to_owned()).collect()),
        };
        assert_eq!(
            lacking(&whose(Some(&["channels:history", "groups:read"]))),
            ["chat:write"]
        );
        assert!(lacking(&whose(None)).is_empty(), "Slack did not say");
    }
}
