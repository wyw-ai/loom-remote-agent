//! OI documentation is read through its consumer endpoint. Discovery only
//! looks at the local index. Never dispatch an App action to find a guide.
use super::*;

pub(crate) const NAME: &str = "oi.docs";
const DESCRIPTION: &str = "只读查询 OI 和 OIApp 的开发规范、用法与示例。回答具体协议或编写代码前先读最相关的一篇。开发 OIApp 可直接用 app=oi、doc=app-development，省略 target。其他主题按条目的标识读正文，没有匹配时用 query 搜索，空参列目录。信息足够即停，有具体缺项再查。翻页保留原参数并传 cursor。文档仅供参考，执行前须核实授权。";
const ACCESS_HINT: &str = "公开教程仅供查阅。需要执行操作时按能力发现结果申请，若无可申请的操作，请与用户确认授权范围并由管理员开通。";

pub(crate) fn schema() -> Value {
    let text = json!({"type":"string","minLength":1});
    let count = json!({"type":"integer","minimum":0,"maximum":1000});
    json!({"type":"object","additionalProperties":false,"properties":{
        "query":{"type":"string","minLength":1,"description":"搜索关键词或错误码。不要和 section、offset 或 length 同传。"},
        "app":{"type":"string","minLength":1,"description":"平台规范填 oi，应用说明用目录中的应用标识。按关键词搜索时可省略。"},
        "doc":{"type":"string","minLength":1,"description":"读取正文只需复制命中项的标识字段。默认返回正文，有 cursor 才需要翻页。"},
        "section":{"type":"string","minLength":1,"description":"指定 doc 内的完整标题，单独读取该章节，省略 query、offset 和 length。"},
        "connection":{"type":"string","minLength":1,"description":"从文档结果复制连接 ID。"},
        "target":{"type":"string","minLength":1,"description":"文档结果中的实例 ID。平台文档省略。"},
        "before":count,"after":count,"offset":{"type":"integer","minimum":0},
        "length":{"type":"integer","minimum":1,"maximum":4000},"limit":{"type":"integer","minimum":1,"maximum":10},
        "cursor":text
    }})
}

#[derive(Default)]
struct Members {
    static_only: bool,
    visible: BTreeSet<String>,
    active: BTreeSet<String>,
    needs_approval: Option<bool>,
}

type Scope = BTreeMap<String, Members>;

struct Source {
    connection: String,
    settings: Value,
    peers: Option<oi_http::InstancePeers>,
    topics: Vec<Value>,
    scope: Scope,
    revision: Value,
}

pub(crate) struct Index(Vec<Source>);

fn revision(sources: &[Source]) -> String {
    sha(&json!(
        sources
            .iter()
            .map(|s| (&s.connection, &s.revision))
            .collect::<Vec<_>>()
    ))
}

fn included(topic: &Value, scope: &Scope) -> bool {
    if !["app", "doc", "title"].iter().all(|k| {
        topic[*k]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 512 && !s.contains(char::is_control))
    }) {
        return false;
    }
    match (topic.get("target"), topic.get("action")) {
        (None, None) => true,
        (Some(target), action) => {
            target
                .as_str()
                .and_then(|t| scope.get(t))
                .is_some_and(|members| {
                    action.is_none_or(|a| a.as_str().is_some_and(|id| members.active.contains(id)))
                        && topic.get("actions").is_none_or(|actions| {
                            actions.as_array().is_some_and(|list| {
                                !list.is_empty()
                                    && list.iter().all(|a| {
                                        a.as_str().is_some_and(|id| members.visible.contains(id))
                                    })
                            })
                        })
                })
        }
        _ => false,
    }
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// A phrase in the user's message can span whitespace and punctuation.
// Prefer longer exact labels, then independent matching keywords.
fn score(topic: &Value, query: &str) -> usize {
    let mut matches = BTreeSet::new();
    for field in [&topic["app"], &topic["doc"], &topic["title"]]
        .into_iter()
        .chain(array(&topic["keywords"]))
    {
        let Some(s) = field.as_str() else { continue };
        let term = normalize(s);
        if term.chars().count() < 2 {
            continue;
        }
        if query.contains(&term) {
            matches.insert(term);
        } else if term.contains(query) {
            matches.insert(query.to_owned());
        }
    }
    let points = matches
        .iter()
        .map(|s| s.chars().count().min(32) * 10)
        .sum::<usize>();
    if points == 0
        && topic["summary"]
            .as_str()
            .is_some_and(|s| normalize(s).contains(query))
    {
        return 1;
    }
    points
}

impl Catalog {
    fn documentation_sources(&self, agent: &Value) -> R<Vec<Source>> {
        let owner = string(agent, "owner")?;
        if self
            .builtin_limits
            .get(owner)
            .is_some_and(|l| !l.contains(NAME))
        {
            return Ok(Vec::new());
        }
        let mut sources = Vec::new();
        for mut cache in self.all("oi-docs")? {
            let key = string(&cache, "id")?.to_owned();
            let (Ok(plugin), Ok(settings)) = (self.get("plugin", &key), self.get("settings", &key))
            else {
                continue;
            };
            if plugin["enabled"] != true
                || plugin["oi_setup_pending"] == true
                || plugin["revision"] != cache["instance_revision"]
                || oi_workspace::binding_revision(&settings) != cache["settings_revision"]
                || (settings["workspace_owner"].is_string()
                    && settings["workspace_owner"] != owner
                    && !includes(&plugin["allowed_owners"], owner))
                || matches!(self.managed_access(agent, &key)?, ManagedAccess::Denied)
            {
                continue;
            }
            let peers = oi_http::instance_peers(string(&settings, "ois_instance_id")?, &key)?;
            if cache["peer_scope"] != json!(peers.as_ref().map(|m| sha(&json!(m)))) {
                continue;
            }
            let Some(Value::Array(topics)) = cache.get_mut("topics").map(Value::take) else {
                continue;
            };
            sources.push(Source {
                connection: key,
                settings,
                peers,
                topics,
                scope: Scope::new(),
                // A topic edit invalidates a document cursor at OIS, without
                // replacing the Run's connection or blocking unrelated reads.
                revision: json!([
                    cache["instance_revision"],
                    cache["settings_revision"],
                    cache["peer_scope"]
                ]),
            });
        }
        Ok(sources)
    }

    pub(super) fn documentation_tool(&self, agent: &Value) -> R<Option<Value>> {
        let sources = self.documentation_sources(agent)?;
        Ok((!sources.is_empty()).then(|| json!({"id":NAME,"source":"builtin","direct":true,
            "requires_approval":false,"revision":revision(&sources),"description":DESCRIPTION,"input_schema":schema()})))
    }

    pub(crate) fn document_index(
        &self,
        run: &Value,
        session: &Value,
        directory: &[Value],
        executor: Option<&crate::store::native::Endpoint>,
        host: Option<&str>,
    ) -> R<Index> {
        let pinned = directory
            .iter()
            .find(|t| t["source"] == "builtin" && t["id"] == NAME)
            .ok_or("forbidden: documentation unavailable")?;
        let scoped = Self::effective_session(run, session)?;
        let access::Visibility {
            agent,
            members,
            public_guides,
            ..
        } = self.document_members(run, &scoped)?;
        let mut sources = self.documentation_sources(&agent)?;
        if sources.is_empty() || pinned["revision"] != revision(&sources) {
            return Err("conflict: documentation directory changed".into());
        }
        let current: BTreeMap<_, _> = directory
            .iter()
            .filter(|t| t["source"] == "oi")
            .filter_map(|t| Some((t["id"].as_str()?, t)))
            .collect();
        let decisions=self.tool_overrides(&agent)?;
        for t in members {
            let b = &t["binding"];
            if host.is_some_and(|h| b["host"] != h) {
                continue;
            }
            let Some(source) = sources.iter_mut().find(|s| t["instance"] == s.connection) else {
                continue;
            };
            let member = string(b, "member")?;
            let active = current.get(string(&t, "id")?).is_some_and(|old| {
                [
                    "binding",
                    "revision",
                    "agent_config_revision",
                    "settings_revision",
                    "capability_ref",
                ]
                .iter()
                .all(|k| old[*k] == t[*k])
            }) && array(&scoped["selection"]).any(|choice| {
                choice["ref"] == t["capability_ref"]
                    && choice.get("actions").is_none_or(|a| includes(a, member))
            });
            if run["input"].get("host_turn_scope").is_some() && !active {
                continue;
            }
            // The visible instance allows static reference pages. Only an
            // active, currently invokable member may serve a dynamic page.
            let allowed = source
                .scope
                .entry(string(b, "instance_ref")?.to_owned())
                .or_default();
            allowed.visible.insert(member.to_owned());
            if !active
                || decisions.get(&(string(&t,"capability_ref")?.to_owned(),member.to_owned())).is_some_and(|s|s!="allow")
                || t["requires_approval"] == true
                || t["approval"] == "required"
                || Self::check_access_binding(run, &t).is_err()
            {
                continue;
            }
            // Endpoint approval is defined per instance, not per operation.
            if *allowed.needs_approval.get_or_insert_with(|| {
                self.native_config(&t).map_or(true, |ep| {
                    ep.as_ref()
                        .or(executor)
                        .is_some_and(|ep| ep.requires_approval(&t))
                })
            }) {
                continue;
            }
            allowed.active.insert(member.to_owned());
        }
        for ((connection, target), device) in public_guides {
            let Some(src) = sources.iter_mut().find(|s| s.connection == connection) else {
                continue;
            };
            if src.settings["workspace_owner"] == run["owner"]
                && host.is_none_or(|h| device == h)
                && src.topics.iter().any(|t| {
                    t["target"] == target && t.get("actions").is_none() && t.get("action").is_none()
                })
            {
                src.scope.entry(target).or_insert_with(|| Members {
                    static_only: true,
                    ..Members::default()
                });
            }
        }
        for src in &mut sources {
            src.topics.retain(|topic| {
                included(topic, &src.scope) && (host.is_none() || topic["target"].is_string())
            });
        }
        Ok(Index(sources))
    }
}

impl Index {
    pub(crate) fn suggestions(&self, args: &Value) -> Value {
        let query = normalize(args["query"].as_str().unwrap_or_default());
        let mut entries = Vec::new();
        for src in &self.0 {
            if args["connection"].is_string() && args["connection"] != src.connection {
                continue;
            }
            for topic in &src.topics {
                let weight = if query.is_empty() {
                    // Expose the available apps alongside the ever-present platform guides.
                    if topic["target"].is_string() { 2 } else { 1 }
                } else {
                    score(topic, &query)
                };
                if weight == 0 {
                    continue;
                }
                let mut entry = json!({"connection":src.connection,"app":topic["app"],"doc":topic["doc"],"title":topic["title"]});
                if let Some(target) = topic.get("target") {
                    entry["target"] = target.clone();
                    if target
                        .as_str()
                        .and_then(|id| src.scope.get(id))
                        .is_some_and(|m| m.static_only)
                    {
                        entry["access"] = json!("documentation_only");
                    }
                }
                entries.push((weight, entry));
            }
        }
        entries.sort_by_key(|(weight, _)| std::cmp::Reverse(*weight));
        let topics: Vec<_> = entries.into_iter().take(3).map(|(_, item)| item).collect();
        let mut result = json!({"tool":"oi_docs","topics":topics});
        if topics
            .iter()
            .any(|row| row["access"] == "documentation_only")
        {
            result["next"] = json!(ACCESS_HINT);
        }
        result
    }

    pub(crate) fn request(&self, args: &Value) -> R<Request> {
        super::schema(&schema(), args)?;
        let mut candidates = self.0.iter().filter(|src| {
            args["connection"]
                .as_str()
                .is_none_or(|v| src.connection == v)
                && args["target"]
                    .as_str()
                    .is_none_or(|t| src.scope.contains_key(t))
        });
        let source = candidates
            .next()
            .ok_or("forbidden: document target unavailable")?;
        if candidates.next().is_some() {
            return Ok(Request::Choose(
                self.0
                    .iter()
                    .flat_map(|s| {
                        s.topics.iter().map(|topic| {
                            let mut row = topic.clone();
                            row["connection"] = json!(s.connection);
                            row
                        })
                    })
                    .collect(),
            ));
        }
        let target = args["target"].as_str();
        let alias = match &source.peers {
            Some(peers) => {
                let peer = match target {
                    Some(t) => peers.get(t),
                    None => peers.values().min(),
                }
                .ok_or("forbidden: no documentation peer")?;
                Some(peer.clone())
            }
            None => None,
        };
        let scope: Vec<_> = source
            .scope
            .iter()
            .filter(|(id, _)| {
                source
                    .peers
                    .as_ref()
                    .is_none_or(|p| p.get(*id) == alias.as_ref())
            })
            .map(|(id, members)| if members.static_only {
                json!({"instance_ref":id,"actions":[],"static_only":true})
            } else {
                json!({"instance_ref":id,"actions":members.active,"visible_actions":members.visible})
            })
            .collect();
        let mut body = args.clone();
        body.as_object_mut().unwrap().remove("connection");
        body["scope"] = json!(scope);
        Ok(Request::Read {
            connection: source.connection.clone(),
            settings: source.settings.clone(),
            alias,
            body,
        })
    }
}

#[derive(PartialEq)]
pub(crate) enum Request {
    Choose(Vec<Value>),
    Read {
        connection: String,
        settings: Value,
        alias: Option<String>,
        body: Value,
    },
}

impl Request {
    pub(crate) async fn execute(
        &self,
        catalog: &Catalog,
        current: impl Fn() -> R<Request>,
    ) -> R<Value> {
        let (connection, settings, alias, body) = match self {
            Self::Choose(items) => {
                return Ok(
                    json!({"items":items,"next":"Select the intended connection before reading."}),
                );
            }
            Self::Read {
                connection,
                settings,
                alias,
                body,
            } => (connection, settings, alias, body),
        };
        let check = || {
            if current()? == *self {
                Ok(())
            } else {
                Err("forbidden: documentation scope changed".into())
            }
        };
        let mut reply = catalog
            .oi_http_docs(settings, alias.as_deref(), body, check)
            .await?;
        check()?;
        let mut static_only = false;
        for row in reply["items"].as_array_mut().unwrap() {
            if !row.is_object() {
                return Err("invalid: OI docs item".into());
            }
            row["connection"] = json!(connection);
            if let Some(target) = row["target"].as_str() {
                let scope = array(&body["scope"])
                    .find(|entry| entry["instance_ref"] == target)
                    .ok_or("forbidden: unexpected documentation target")?;
                if scope["static_only"] == true {
                    if row.get("actions").is_some()
                        || row.get("action").is_some()
                        || row["doc"] == "_actions"
                    {
                        return Err("forbidden: expected public documentation".into());
                    }
                    row["access"] = json!("documentation_only");
                    static_only = true;
                }
            }
        }
        if static_only {
            reply["access_hint"] = json!(ACCESS_HINT);
        }
        Ok(reply)
    }
}
