use rv_business::agent::{self, ListOptions, ToolError, WriteInput};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read};

#[derive(Clone, Copy)]
struct Command {
    name: &'static str,
    description: &'static str,
    required: &'static str,
    optional: &'static str,
}
const COMMANDS: &[Command] = &[
    Command {
        name: "shops.list",
        description: "列出 RV 店铺摘要",
        required: "",
        optional: "has-products,limit,cursor,select",
    },
    Command {
        name: "shops.get",
        description: "读取指定 RV 店铺摘要",
        required: "shop",
        optional: "select",
    },
    Command {
        name: "chats.list",
        description: "读取本地会话摘要，不标记已读",
        required: "",
        optional: "shop,all-shops,has-products,refresh,unread,limit,cursor,select",
    },
    Command {
        name: "chats.sync",
        description: "同步 Inbox，不同步全部会话详情或改变任务开关",
        required: "shop",
        optional: "",
    },
    Command {
        name: "messages.list",
        description: "读取本地最近消息及增量 checkpoint",
        required: "",
        optional: "shop,chat,all-shops,has-products,incoming,refresh,limit,cursor,select",
    },
    Command {
        name: "messages.get",
        description: "读取一条消息详情及商品上下文",
        required: "shop,chat,message",
        optional: "select",
    },
    Command {
        name: "messages.changes",
        description: "读取 since 后的本地消息新增或更新，或使用 cursor 继续分页",
        required: "shop,chat",
        optional: "since,cursor,limit,select",
    },
    Command {
        name: "messages.sync",
        description: "同步指定 Thread，不改变 GUI 选中会话",
        required: "shop,chat",
        optional: "",
    },
    Command {
        name: "messages.send",
        description: "使用既有 outbox 发送文字，保留人工草稿",
        required: "shop,chat,request-id",
        optional: "text,text-file,stdin",
    },
    Command {
        name: "offers.list",
        description: "读取本地报价及当前动作",
        required: "",
        optional: "shop,all-shops,has-products,refresh,chat,status,limit,cursor,select",
    },
    Command {
        name: "offers.get",
        description: "读取指定报价及实际可用动作",
        required: "shop,chat,message",
        optional: "select",
    },
    Command {
        name: "offers.accept",
        description: "接受当前买家报价",
        required: "shop,chat,message,request-id",
        optional: "",
    },
    Command {
        name: "offers.reject",
        description: "拒绝当前买家报价",
        required: "shop,chat,message,request-id",
        optional: "",
    },
    Command {
        name: "offers.counter",
        description: "按原币种还价，金额为十进制字符串",
        required: "shop,chat,message,request-id,amount,currency",
        optional: "",
    },
    Command {
        name: "operations.get",
        description: "查询原写操作，不重新提交",
        required: "shop,operation",
        optional: "",
    },
];
fn spec(name: &str) -> Result<Command, ToolError> {
    COMMANDS
        .iter()
        .find(|c| c.name == name)
        .copied()
        .ok_or_else(|| ToolError::usage("未知命令，使用 schema 查看工具列表"))
}
fn names(s: &str) -> impl Iterator<Item = &str> {
    s.split(',').filter(|s| !s.is_empty())
}
fn schema(path: Option<&str>) -> Result<Value, ToolError> {
    let data = if let Some(path) = path {
        let c = spec(path)?;
        let args=names(c.required).chain(names(c.optional)).map(|name| {
            (name.to_string(),json!({"type":match name {"limit"=>"integer","unread"|"stdin"|"has-products"|"all-shops"|"incoming"|"refresh"=>"boolean",_=>"string"},"required":names(c.required).any(|s|s==name)}))
        }).collect::<serde_json::Map<_,_>>();
        json!({"name":c.name,"description":c.description,"arguments":args,"global_arguments":{"data-dir":{"type":"string","required":false}},
            "constraints":{"text_input":"messages.send: text, text-file, stdin 三选一","incremental":"messages.changes: since, cursor 二选一","limit":"1..100, 默认20","batch":"list: shop 或 all-shops 二选一；refresh 仅首页；批量只读不含批量发送或报价变更"},
            "output":{"contract_version":2,"ok":"boolean","data":"object or array","meta":"optional: fetched_at, has_more=true, next_cursor, checkpoint (messages only), shops (batch ID/name map), checked_shops, refreshed_at, partial=true, errors; absent has_more/truncation flags mean false","error":"code, message, operation_id?, next_action"},
            "exit_codes":{"0":"调用成功，业务状态需检查 data.state","2":"参数错误","3":"对象不存在","4":"前置条件不满足","5":"冲突","6":"明确失败","7":"写结果未知","8":"工作区或调用入口不可用"}})
    } else {
        json!(
            COMMANDS
                .iter()
                .map(|c| json!({"name":c.name,"description":c.description}))
                .collect::<Vec<_>>()
        )
    };
    Ok(agent::success(data, json!({})))
}
struct Input {
    command: String,
    flags: BTreeMap<String, String>,
}
fn parse(args: &[String]) -> Result<Input, ToolError> {
    if args.len() < 2 {
        return Err(ToolError::usage("使用 schema 或 <资源> <动作>"));
    }
    let command = format!("{}.{}", args[0], args[1]);
    let c = spec(&command)?;
    let mut flags = BTreeMap::new();
    let mut i = 2;
    while i < args.len() {
        let flag = args[i]
            .strip_prefix("--")
            .ok_or_else(|| ToolError::usage("参数必须使用 --名称 值"))?;
        if !names(c.required)
            .chain(names(c.optional))
            .chain(["data-dir"])
            .any(|name| name == flag)
        {
            return Err(ToolError::usage(format!("未知参数 --{flag}")));
        }
        let value = if matches!(
            flag,
            "unread" | "stdin" | "has-products" | "all-shops" | "incoming" | "refresh"
        ) {
            "true".to_owned()
        } else {
            i += 1;
            args.get(i)
                .ok_or_else(|| ToolError::usage(format!("缺少 --{flag} 的值")))?
                .clone()
        };
        if flags.insert(flag.to_owned(), value).is_some() {
            return Err(ToolError::usage(format!("参数 --{flag} 重复")));
        }
        i += 1;
    }
    for required in names(c.required) {
        if !flags.contains_key(required) {
            return Err(ToolError::usage(format!("缺少 --{required}")));
        }
    }
    if matches!(
        command.as_str(),
        "chats.list" | "messages.list" | "offers.list"
    ) {
        if flags.contains_key("shop") == flags.contains_key("all-shops") {
            return Err(ToolError::usage(
                "shop 与 all-shops 必须提供一个且不能同时提供",
            ));
        }
        if flags.contains_key("all-shops") && flags.contains_key("chat") {
            return Err(ToolError::usage("all-shops 不能同时指定 chat"));
        }
        if command == "messages.list"
            && !flags.contains_key("all-shops")
            && !flags.contains_key("chat")
        {
            return Err(ToolError::usage("单店铺 messages list 需要 chat"));
        }
        if flags.contains_key("refresh") && flags.contains_key("cursor") {
            return Err(ToolError::usage(
                "refresh 仅用于首页，不能与 cursor 同时提供",
            ));
        }
    }
    if command == "messages.changes"
        && ["since", "cursor"]
            .iter()
            .filter(|s| flags.contains_key(**s))
            .count()
            != 1
    {
        return Err(ToolError::usage(
            "since 与 cursor 必须提供一个且不能同时提供",
        ));
    }
    if command == "messages.send"
        && ["text", "text-file", "stdin"]
            .iter()
            .filter(|s| flags.contains_key(**s))
            .count()
            != 1
    {
        return Err(ToolError::usage("text、text-file、stdin 必须三选一"));
    }
    Ok(Input { command, flags })
}
fn read_text(flags: &BTreeMap<String, String>) -> Result<Option<String>, ToolError> {
    if let Some(text) = flags.get("text") {
        return Ok(Some(text.clone()));
    }
    let mut reader: Box<dyn Read> = if let Some(path) = flags.get("text-file") {
        Box::new(std::fs::File::open(path).map_err(|_| ToolError::usage("无法读取正文文件"))?)
    } else if flags.contains_key("stdin") {
        Box::new(std::io::stdin())
    } else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(16385)
        .read_to_end(&mut bytes)
        .map_err(|_| ToolError::usage("读取正文失败"))?;
    if bytes.len() > 16384 {
        return Err(ToolError::usage("正文超过 16384 字节"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| ToolError::usage("正文必须为 UTF-8"))
}
async fn run(args: Vec<String>) -> Result<Value, ToolError> {
    if args.is_empty() || args == ["--help"] {
        return schema(None);
    }
    if args == ["--version"] {
        return Ok(agent::success(
            json!({"version":env!("CARGO_PKG_VERSION")}),
            json!({}),
        ));
    }
    if args[0] == "schema" {
        if args.len() > 2 {
            return Err(ToolError::usage("schema 只接受一个命令路径"));
        }
        return schema(args.get(1).map(String::as_str));
    }
    if args.last().is_some_and(|s| s == "--help") {
        if args.len() == 2 {
            let matches = COMMANDS
                .iter()
                .filter(|c| c.name.starts_with(&format!("{}.", args[0])))
                .map(|c| json!({"name":c.name,"description":c.description}))
                .collect::<Vec<_>>();
            return Ok(agent::success(json!(matches), json!({})));
        }
        if args.len() >= 3 {
            return schema(Some(&format!("{}.{}", args[0], args[1])));
        }
    }
    let input = parse(&args)?;
    let get = |key: &str| input.flags.get(key).map(String::as_str);
    let paths = if let Some(dir) = get("data-dir") {
        rv_core::StorePaths::in_dir(dir.into())
    } else {
        rv_core::StorePaths::default_dir()
            .map_err(|_| ToolError::new("workspace_unavailable", "无法定位工作区", 8))?
    };
    let command = input.command.as_str();
    if command.ends_with(".sync") {
        return agent::synchronize(&paths, get("shop").unwrap(), get("chat")).await;
    }
    if command == "operations.get" {
        return agent::operation(&paths, get("shop").unwrap(), get("operation").unwrap());
    }
    if command == "messages.send"
        || matches!(
            command,
            "offers.accept" | "offers.reject" | "offers.counter"
        )
    {
        let text = read_text(&input.flags)?;
        return agent::mutate(
            &paths,
            WriteInput {
                command,
                shop: get("shop").unwrap(),
                chat: get("chat").unwrap(),
                message: get("message"),
                text: text.as_deref(),
                amount: get("amount"),
                currency: get("currency"),
                request_id: get("request-id").unwrap(),
            },
        )
        .await;
    }
    let limit = get("limit")
        .map(|s| {
            s.parse::<usize>()
                .ok()
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(|| ToolError::usage("limit 必须在1到100之间"))
        })
        .transpose()?
        .unwrap_or(20);
    let options = ListOptions {
        limit,
        cursor: get("cursor").map(str::to_owned),
        since: get("since").map(str::to_owned),
        unread: get("unread").is_some(),
        has_products: get("has-products").is_some(),
        all_shops: get("all-shops").is_some(),
        incoming: get("incoming").is_some(),
        status: get("status").map(str::to_owned),
        select: get("select").map(str::to_owned),
    };
    if get("refresh").is_some() {
        agent::query_refreshed(&paths, command, get("shop"), get("chat"), &options).await
    } else {
        agent::query(
            &paths,
            command,
            get("shop"),
            get("chat"),
            get("message"),
            &options,
        )
    }
}
#[tokio::main]
async fn main() {
    let (output, exit) = match run(std::env::args().skip(1).collect()).await {
        Ok(value) => (value, 0),
        Err(error) => (error.envelope(), error.exit),
    };
    println!("{output}");
    std::process::exit(exit.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn discovery_never_opens_a_workspace_and_invalid_arguments_are_json_errors() {
        let output = run(vec!["schema".into(), "messages.send".into()])
            .await
            .unwrap();
        assert_eq!(output["data"]["arguments"]["request-id"]["required"], true);
        for args in [
            vec![
                "messages", "list", "--shop", "x", "--chat", "y", "--limit", "0",
            ],
            vec!["messages", "changes", "--shop", "x", "--chat", "y"],
            vec!["shops", "list", "--unknown"],
            vec!["offers", "list"],
            vec!["offers", "list", "--shop", "x", "--all-shops"],
            vec!["messages", "list", "--all-shops", "--chat", "y"],
            vec![
                "offers",
                "list",
                "--all-shops",
                "--refresh",
                "--cursor",
                "c_old",
            ],
        ] {
            let e = run(args.into_iter().map(str::to_owned).collect())
                .await
                .unwrap_err();
            assert_eq!(e.exit, 2);
            assert_eq!(e.envelope()["ok"], false);
        }
    }
}
