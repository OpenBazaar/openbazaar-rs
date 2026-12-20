//! Direct messages between this node and another store, outside an order.
//!
//! Letters reuse the same sealed Tor/PeerLink transport as order chat and
//! classified contact (`kind: "dm"` on `POST /mail` / `POST /mail/reply`).
//! Threads are vault-sealed in `dms.obv`. Conversation ids are stable for a
//! pair of store keys so both sides can address the same thread.

use std::path::{Path, PathBuf};

use bitcoin::hashes::{sha256, Hash, HashEngine};
use openbazaar_protocol::StoreId;
use serde_json::{json, Value};
use tormail::{seal_message, ReplyPublic, SenderKey};

use crate::escrow_mail::hex;
use crate::messages::{self, MAX_MESSAGES};
use crate::order_mail::{body_bytes, mail_key, MailError, STORE_MAIL};
use crate::own_listings::{capitalize, StoreError};
use crate::sales::{refused, retry};
use crate::vault::Vault;
use crate::{Error, Node};

const FILE: &str = "dms.obv";
const MAX_THREADS: usize = 500;
const MAX_THREADS_PER_PEER: usize = 5;

#[derive(Clone)]
struct Thread {
    id: [u8; 16],
    /// The other party's store key (x-only).
    peer: [u8; 32],
    /// Display name known for that peer, when available.
    peer_name: String,
    /// True when this node received the first letter (store being messaged).
    as_recipient: bool,
    /// Sender id pinned after the first inbound letter (recipient side).
    peer_sender: Option<[u8; 32]>,
    reply_url: String,
    reply_key: [u8; 32],
    drop: [u8; 16],
    messages: Value,
}

pub(crate) struct DmBook {
    path: PathBuf,
    vault: Vault,
    threads: Vec<Thread>,
}

impl DmBook {
    pub(crate) fn open(dir: &Path, vault: Vault) -> Result<Self, Error> {
        let path = dir.join(FILE);
        let mut book = Self { path, vault, threads: Vec::new() };
        let Some(bytes) = book.vault.read_sealed(&book.path)? else {
            return Ok(book);
        };
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Detail(format!("{FILE} could not be read")))?;
        for row in value["threads"].as_array().into_iter().flatten() {
            if let Some(thread) = thread_of(row) {
                book.threads.push(thread);
            }
        }
        Ok(book)
    }

    fn save(&self) -> Result<(), StoreError> {
        let threads: Vec<Value> = self.threads.iter().map(thread_value).collect();
        let bytes = serde_json::to_vec(&json!({ "v": 1, "threads": threads })).map_err(|err| StoreError::Failed(err.to_string()))?;
        self.vault.write_sealed(&self.path, &bytes).map_err(|err| StoreError::Failed(err.to_string()))
    }
}

fn thread_of(value: &Value) -> Option<Thread> {
    Some(Thread {
        id: crate::escrow_mail::parse_id(value["id"].as_str()?)?,
        peer: crate::stores::unhex32(value["peer"].as_str()?)?,
        peer_name: value["peerName"].as_str().unwrap_or("").to_string(),
        as_recipient: value["asRecipient"].as_bool()?,
        peer_sender: value["peerSender"].as_str().and_then(crate::stores::unhex32),
        reply_url: value["replyUrl"].as_str()?.to_string(),
        reply_key: crate::stores::unhex32(value["replyKey"].as_str()?)?,
        drop: crate::escrow_mail::parse_id(value["drop"].as_str()?)?,
        messages: value["messages"].clone(),
    })
}

fn thread_value(thread: &Thread) -> Value {
    json!({
        "id": hex(&thread.id),
        "peer": hex(&thread.peer),
        "peerName": thread.peer_name,
        "asRecipient": thread.as_recipient,
        "peerSender": thread.peer_sender.map(|key| hex(&key)),
        "replyUrl": thread.reply_url,
        "replyKey": hex(&thread.reply_key),
        "drop": hex(&thread.drop),
        "messages": thread.messages,
    })
}

fn public_thread(thread: &Thread) -> Value {
    json!({
        "id": hex(&thread.id),
        "peer": hex(&thread.peer),
        "peerName": thread.peer_name,
        "asRecipient": thread.as_recipient,
        "messages": thread.messages,
    })
}

/// Stable conversation id for a pair of store keys.
pub(crate) fn thread_id(a: &[u8; 32], b: &[u8; 32]) -> [u8; 16] {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    let mut engine = sha256::Hash::engine();
    engine.input(b"ob/dm/v1");
    engine.input(first);
    engine.input(second);
    let digest = sha256::Hash::from_engine(engine).to_byte_array();
    digest[..16].try_into().expect("16 bytes")
}

fn dm_target(onion: &str, fallback: Option<&str>) -> Option<String> {
    let onion = onion.trim();
    if !onion.is_empty() {
        let host = if onion.ends_with(".onion") { onion.to_string() } else { format!("{onion}.onion") };
        return Some(format!("http://{host}{STORE_MAIL}"));
    }
    fallback.map(|base| format!("{base}{STORE_MAIL}"))
}

fn store_detail(err: StoreError) -> String {
    match err {
        StoreError::Invalid(message) | StoreError::Failed(message) => message,
        StoreError::NotFound => "not found".into(),
        StoreError::Locked(state) => state.into(),
    }
}

fn dm_reply_route(body: &Value) -> Result<(String, [u8; 32], [u8; 16]), MailError> {
    let url = crate::peer_http::sale_base(body["replyUrl"].as_str().unwrap_or("")).map_err(|_| refused("that message has no reply route"))?;
    let key = crate::stores::unhex32(body["replyKey"].as_str().unwrap_or("")).ok_or_else(|| refused("that message has no reply route"))?;
    let drop = crate::escrow_mail::parse_id(body["drop"].as_str().unwrap_or("")).ok_or_else(|| refused("that message has no reply route"))?;
    ReplyPublic::from_bytes(key).map_err(|_| refused("that message has no reply route"))?;
    Ok((url, key, drop))
}

impl Node {
    pub(crate) fn dms(&self) -> std::sync::MutexGuard<'_, DmBook> {
        self.dms.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn dm_threads_value(&self) -> Value {
        let threads: Vec<Value> = self.dms().threads.iter().map(public_thread).collect();
        json!({ "threads": threads })
    }

    pub(crate) fn dm_thread_value(&self, id: &str) -> Option<Value> {
        let id = crate::escrow_mail::parse_id(id)?;
        self.dms().threads.iter().find(|thread| thread.id == id).map(public_thread)
    }

    /// Aggregated conversation summaries for the chat rail: DMs plus order/sale threads.
    pub(crate) fn conversations_value(&self) -> Value {
        let mut conversations = Vec::new();
        {
            let book = self.dms();
            for thread in &book.threads {
                let (preview, at) = last_message_preview(&thread.messages);
                let connected = self.peer_connected(&thread.peer);
                let name = if thread.peer_name.is_empty() {
                    self.peer_display_name(&thread.peer)
                } else {
                    thread.peer_name.clone()
                };
                conversations.push(json!({
                    "id": format!("dm:{}", hex(&thread.id)),
                    "kind": "dm",
                    "threadId": hex(&thread.id),
                    "peer": hex(&thread.peer),
                    "name": name,
                    "avatar": self.peer_avatar(&thread.peer),
                    "connected": connected,
                    "lastMessage": preview,
                    "lastAt": at,
                }));
            }
        }
        {
            let orders = self.orders();
            for order in orders.on_network() {
                let Some(remote) = order.remote.as_ref() else { continue };
                let messages = remote.get("messages").cloned().unwrap_or_else(|| json!([]));
                let (preview, at) = last_message_preview(&messages);
                let peer = crate::stores::unhex32(&order.store_id);
                let connected = peer.is_some_and(|key| self.peer_connected(&key));
                let name = if order.seller.trim().is_empty() {
                    peer.map(|key| self.peer_display_name(&key)).unwrap_or_else(|| short_peer(&order.store_id))
                } else {
                    order.seller.clone()
                };
                conversations.push(json!({
                    "id": format!("order:{}", order.id),
                    "kind": "order",
                    "orderId": order.id,
                    "peer": order.store_id,
                    "name": name,
                    "avatar": peer.map(|key| self.peer_avatar(&key)).unwrap_or(Value::Null),
                    "connected": connected,
                    "lastMessage": preview,
                    "lastAt": at,
                }));
            }
        }
        {
            let sales = self.sales();
            for sale in sales.list() {
                let id = sale["id"].as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    continue;
                }
                let messages = sale.get("messages").cloned().unwrap_or_else(|| json!([]));
                let (preview, at) = last_message_preview(&messages);
                let buyer = sale["buyer"].as_str().unwrap_or("Buyer");
                conversations.push(json!({
                    "id": format!("sale:{id}"),
                    "kind": "sale",
                    "saleId": id,
                    "peer": sale["buyerSender"].as_str().unwrap_or(""),
                    "name": buyer,
                    "avatar": Value::Null,
                    "connected": sale["replyUrl"].as_str().is_some_and(|url| !url.is_empty()),
                    "lastMessage": preview,
                    "lastAt": at,
                }));
            }
        }
        conversations.sort_by(|a, b| {
            let at_a = a["lastAt"].as_u64().unwrap_or(0);
            let at_b = b["lastAt"].as_u64().unwrap_or(0);
            at_b.cmp(&at_a).then_with(|| a["id"].as_str().unwrap_or("").cmp(b["id"].as_str().unwrap_or("")))
        });
        json!({ "conversations": conversations })
    }

    fn peer_connected(&self, peer: &[u8; 32]) -> bool {
        let id = StoreId::from_bytes(*peer);
        if self.replicas().url_of(&id).is_some() {
            return true;
        }
        self.catalog()
            .stores
            .iter()
            .any(|store| store.id == id && store.details.as_ref().is_some_and(|d| !d.onion.trim().is_empty()))
    }

    fn peer_display_name(&self, peer: &[u8; 32]) -> String {
        let id = StoreId::from_bytes(*peer);
        self.catalog()
            .stores
            .iter()
            .find(|store| store.id == id)
            .map(|store| store.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| short_peer(&hex(peer)))
    }

    fn peer_avatar(&self, peer: &[u8; 32]) -> Value {
        let id = StoreId::from_bytes(*peer);
        let avatar = self.catalog().stores.iter().find(|store| store.id == id).and_then(|store| {
            store
                .details
                .as_ref()
                .and_then(|details| details.profile.avatar)
                .map(|hash| hex(&hash))
        });
        json!(avatar)
    }

    /// `POST /dms`: open or continue a direct message with a connected store.
    pub(crate) fn start_dm(&self, body: &Value) -> Result<Value, StoreError> {
        let text = messages::clean_text(body).map_err(StoreError::Invalid)?;
        let peer_hex = body["peer"].as_str().unwrap_or("").trim();
        let peer = crate::stores::unhex32(peer_hex).ok_or_else(|| StoreError::Invalid("Name the store to message.".into()))?;
        if peer == *self.own_store.as_bytes() {
            return Err(StoreError::Invalid("That is your own store.".into()));
        }
        let peer_id = StoreId::from_bytes(peer);
        let store = self
            .catalog()
            .stores
            .iter()
            .find(|store| store.id == peer_id)
            .cloned()
            .ok_or_else(|| StoreError::Invalid("That store is not on this node yet. Follow it first.".into()))?;
        let vendor = crate::stores::mailbox_key(&store).map_err(|err| StoreError::Failed(capitalize(&err)))?;
        let own = *self.own_store.as_bytes();
        let conversation = conversation_bytes(&own, &peer);
        let from = SenderKey::derive(&*self.letter_root_for_dm()?, "dm", &conversation);
        let (reply, drop) = self.dm_reply_secret(&own, &peer)?;
        let reply_url = crate::letter_auth::choose_reply(None, self.sale_reply_url().as_deref())
            .ok_or_else(|| StoreError::Invalid("This node has no address for a reply.".into()))?;
        let message_id = messages::message_id();
        let now = crate::escrow_outbox::now_secs();
        let thread_id = thread_id(&own, &peer);
        let peer_name = store.name.clone();
        {
            let mut book = self.dms();
            if book.threads.iter().all(|thread| thread.id != thread_id) {
                if book.threads.len() >= MAX_THREADS {
                    return Err(StoreError::Invalid("Too many chat threads.".into()));
                }
                let peer_threads = book.threads.iter().filter(|thread| thread.peer == peer).count();
                if peer_threads >= MAX_THREADS_PER_PEER {
                    return Err(StoreError::Invalid("Too many threads with that peer.".into()));
                }
                book.threads.push(Thread {
                    id: thread_id,
                    peer,
                    peer_name: peer_name.clone(),
                    as_recipient: false,
                    peer_sender: None,
                    reply_url: reply_url.clone(),
                    reply_key: *reply.public_key().as_bytes(),
                    drop: drop.0,
                    messages: json!([]),
                });
            }
            let Some(thread) = book.threads.iter_mut().find(|thread| thread.id == thread_id) else {
                return Err(StoreError::Failed("The chat thread could not be kept.".into()));
            };
            if thread.as_recipient {
                return Err(StoreError::Invalid("Reply in this thread instead of opening it again.".into()));
            }
            if !thread.messages.is_array() {
                thread.messages = json!([]);
            }
            let list = thread.messages.as_array_mut().expect("array");
            if !list.iter().any(|message| message["id"] == message_id) {
                list.push(json!({ "id": message_id, "from": "me", "text": text, "at": now }));
                if list.len() > MAX_MESSAGES {
                    list.drain(..list.len() - MAX_MESSAGES);
                }
            }
            thread.peer_name = peer_name.clone();
            thread.reply_url = reply_url.clone();
            thread.reply_key = *reply.public_key().as_bytes();
            thread.drop = drop.0;
            book.save()?;
        }
        let own_name = self.own_record().map(|record| record.name).unwrap_or_default();
        let letter_body = json!({
            "v": 1,
            "kind": "dm",
            "id": message_id,
            "text": text,
            "store": hex(&own),
            "name": own_name,
            "replyUrl": reply_url,
            "replyKey": hex(reply.public_key().as_bytes()),
            "drop": hex(&drop.0),
        });
        let bytes = body_bytes(&letter_body);
        let letter = seal_message(&bytes, &vendor, &from).map_err(|err| StoreError::Failed(err.to_string()))?;
        let target = self.dm_mail_url(&store)?;
        match self.order_outbox.send(mail_key(&target, &conversation, &bytes), &target, &letter.to_bytes()) {
            Ok(crate::escrow_outbox::Sent::Delivered | crate::escrow_outbox::Sent::Queued(_)) => {}
            Err(err) => return Err(StoreError::Invalid(format!("That store did not take the message. {err}"))),
        }
        self.dm_thread_value(&hex(&thread_id)).ok_or_else(|| StoreError::Failed("The chat thread could not be read.".into()))
    }

    /// `POST /dms/{id}/message`: continue an existing DM thread.
    pub(crate) fn dm_reply(&self, id: &str, body: &Value) -> Result<Value, StoreError> {
        let text = messages::clean_text(body).map_err(StoreError::Invalid)?;
        let id = crate::escrow_mail::parse_id(id).ok_or(StoreError::NotFound)?;
        let message_id = messages::message_id();
        let now = crate::escrow_outbox::now_secs();
        let (as_recipient, reply_url, reply_key, drop, peer) = {
            let mut book = self.dms();
            let Some(thread) = book.threads.iter_mut().find(|thread| thread.id == id) else {
                return Err(StoreError::NotFound);
            };
            if !thread.messages.is_array() {
                thread.messages = json!([]);
            }
            let list = thread.messages.as_array_mut().expect("array");
            list.push(json!({ "id": message_id, "from": "me", "text": text, "at": now }));
            if list.len() > MAX_MESSAGES {
                list.drain(..list.len() - MAX_MESSAGES);
            }
            let snapshot = (thread.as_recipient, thread.reply_url.clone(), thread.reply_key, thread.drop, thread.peer);
            book.save()?;
            snapshot
        };
        if as_recipient {
            self.queue_buyer_reply(&reply_url, reply_key, drop, &json!({
                "v": 1,
                "kind": "dm",
                "id": message_id,
                "text": text,
            }))
            .map_err(StoreError::Failed)?;
        } else {
            let peer_id = StoreId::from_bytes(peer);
            let store = self
                .catalog()
                .stores
                .iter()
                .find(|store| store.id == peer_id)
                .cloned()
                .ok_or_else(|| StoreError::Invalid("That store is no longer on this node.".into()))?;
            let vendor = crate::stores::mailbox_key(&store).map_err(|err| StoreError::Failed(capitalize(&err)))?;
            let own = *self.own_store.as_bytes();
            let conversation = conversation_bytes(&own, &peer);
            let from = SenderKey::derive(&*self.letter_root_for_dm()?, "dm", &conversation);
            let (reply, drop_id) = self.dm_reply_secret(&own, &peer)?;
            let reply_url = crate::letter_auth::choose_reply(None, self.sale_reply_url().as_deref())
                .ok_or_else(|| StoreError::Invalid("This node has no address for a reply.".into()))?;
            let own_name = self.own_record().map(|record| record.name).unwrap_or_default();
            let letter_body = json!({
                "v": 1,
                "kind": "dm",
                "id": message_id,
                "text": text,
                "store": hex(&own),
                "name": own_name,
                "replyUrl": reply_url,
                "replyKey": hex(reply.public_key().as_bytes()),
                "drop": hex(&drop_id.0),
            });
            let bytes = body_bytes(&letter_body);
            let letter = seal_message(&bytes, &vendor, &from).map_err(|err| StoreError::Failed(err.to_string()))?;
            let target = self.dm_mail_url(&store)?;
            match self.order_outbox.send(mail_key(&target, &conversation, &bytes), &target, &letter.to_bytes()) {
                Ok(crate::escrow_outbox::Sent::Delivered | crate::escrow_outbox::Sent::Queued(_)) => {}
                Err(err) => return Err(StoreError::Invalid(format!("That store did not take the message. {err}"))),
            }
        }
        self.dm_thread_value(&hex(&id)).ok_or(StoreError::NotFound)
    }

    fn dm_mail_url(&self, store: &openbazaar_protocol::Store) -> Result<String, StoreError> {
        let onion = store.details.as_ref().map(|details| details.onion.as_str()).unwrap_or("");
        if let Some(url) = dm_target(onion, None) {
            return Ok(url);
        }
        if let Some(base) = self.replicas().url_of(&store.id) {
            return Ok(format!("{base}{STORE_MAIL}"));
        }
        Err(StoreError::Invalid(
            "Follow that store before messaging, or wait until its onion is published.".into(),
        ))
    }

    /// A sealed DM reply for a thread this node opened (`as_recipient: false`).
    pub(crate) fn receive_dm_reply(&self, drop: &[u8; 16], sealed: &tormail::SealedReply) -> Result<bool, MailError> {
        let peer = {
            let book = self.dms();
            let Some(thread) = book.threads.iter().find(|thread| thread.drop == *drop && !thread.as_recipient) else {
                return Ok(false);
            };
            thread.peer
        };
        let own = *self.own_store.as_bytes();
        let (secret, _) = self.dm_reply_secret(&own, &peer).map_err(|err| retry(store_detail(err)))?;
        let opened = tormail::open_reply(sealed, &secret).map_err(|_| refused("that reply does not open"))?;
        let body: Value = serde_json::from_slice(&opened.body).map_err(|_| refused("that reply could not be read"))?;
        if body["kind"] != "dm" {
            return Err(refused("that reply is not a direct message"));
        }
        let (message_id, text) = messages::received(&body).ok_or_else(|| refused("that message could not be read"))?;
        let now = crate::escrow_outbox::now_secs();
        let mut book = self.dms();
        let Some(thread) = book.threads.iter_mut().find(|thread| thread.drop == *drop && !thread.as_recipient) else {
            return Ok(false);
        };
        if !thread.messages.is_array() {
            thread.messages = json!([]);
        }
        let list = thread.messages.as_array_mut().expect("array");
        if !list.iter().any(|message| message["id"] == message_id) {
            list.push(json!({ "id": message_id, "from": "them", "text": text, "at": now }));
            if list.len() > MAX_MESSAGES {
                list.drain(..list.len() - MAX_MESSAGES);
            }
        }
        book.save().map_err(|err| retry(store_detail(err)))?;
        Ok(true)
    }

    /// A sealed DM letter for this store's mailbox.
    pub(crate) fn receive_dm(&self, sender: &[u8; 32], body: &Value) -> Result<(), MailError> {
        let peer_store = crate::stores::unhex32(body["store"].as_str().unwrap_or("")).ok_or_else(|| refused("that message names no store"))?;
        if peer_store == *self.own_store.as_bytes() {
            return Err(refused("that message is from this store"));
        }
        let (message_id, text) = messages::received(body).ok_or_else(|| refused("that message could not be read"))?;
        let (url, key, drop) = dm_reply_route(body)?;
        let name = body["name"].as_str().unwrap_or("").trim().to_string();
        let own = *self.own_store.as_bytes();
        let thread_id = thread_id(&own, &peer_store);
        let now = crate::escrow_outbox::now_secs();
        let mut book = self.dms();
        let thread = match book.threads.iter_mut().find(|thread| thread.id == thread_id) {
            Some(thread) => thread,
            None => {
                if book.threads.len() >= MAX_THREADS {
                    return Err(refused("that store cannot take another chat right now"));
                }
                let peer_threads = book.threads.iter().filter(|thread| thread.peer == peer_store).count();
                if peer_threads >= MAX_THREADS_PER_PEER {
                    return Err(refused("that sender has too many open chats"));
                }
                book.threads.push(Thread {
                    id: thread_id,
                    peer: peer_store,
                    peer_name: name.clone(),
                    as_recipient: true,
                    peer_sender: Some(*sender),
                    reply_url: url.clone(),
                    reply_key: key,
                    drop,
                    messages: json!([]),
                });
                book.threads.last_mut().expect("just pushed")
            }
        };
        if let Some(pinned) = thread.peer_sender {
            if pinned != *sender {
                return Err(refused("that message is not from this chat"));
            }
        } else {
            thread.peer_sender = Some(*sender);
        }
        if thread.peer != peer_store {
            return Err(refused("that message is not from this chat"));
        }
        if !name.is_empty() {
            thread.peer_name = name;
        }
        thread.reply_url = url;
        thread.reply_key = key;
        thread.drop = drop;
        if !thread.messages.is_array() {
            thread.messages = json!([]);
        }
        let list = thread.messages.as_array_mut().expect("array");
        if !list.iter().any(|message| message["id"] == message_id) {
            list.push(json!({ "id": message_id, "from": "them", "text": text, "at": now }));
            if list.len() > MAX_MESSAGES {
                list.drain(..list.len() - MAX_MESSAGES);
            }
        }
        book.save().map_err(|err| retry(store_detail(err)))?;
        Ok(())
    }

    fn letter_root_for_dm(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, StoreError> {
        let wallet = self.buyer_wallet();
        let root = wallet.watch.letter_root().map_err(|err| self.dm_letter_err(err))?;
        Ok(zeroize::Zeroizing::new(*root))
    }

    fn dm_reply_secret(&self, own: &[u8; 32], peer: &[u8; 32]) -> Result<(tormail::ReplySecret, tormail::DropId), StoreError> {
        let conversation = conversation_bytes(own, peer);
        let root = self.letter_root_for_dm()?;
        let secret = tormail::letter::derive_secret(&root, "dm-reply", &conversation, 0);
        let drop = tormail::letter::derive_secret(&root, "dm-drop", &conversation, 0);
        Ok((
            tormail::ReplySecret::from_bytes(secret).expect("any 32 bytes are an X25519 secret"),
            tormail::DropId(drop[..16].try_into().expect("16 bytes")),
        ))
    }

    fn dm_letter_err(&self, err: String) -> StoreError {
        match self.lock.state() {
            crate::wallet_lock::State::Unlocked => StoreError::Failed(err),
            state => StoreError::Locked(state.as_str()),
        }
    }
}

fn conversation_bytes(a: &[u8; 32], b: &[u8; 32]) -> Vec<u8> {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    [first.as_slice(), second.as_slice()].concat()
}

fn last_message_preview(messages: &Value) -> (Value, u64) {
    let Some(list) = messages.as_array() else {
        return (Value::Null, 0);
    };
    let Some(last) = list.last() else {
        return (Value::Null, 0);
    };
    let text = last["text"].as_str().unwrap_or("").chars().take(120).collect::<String>();
    let at = last["at"].as_u64().unwrap_or(0);
    if text.is_empty() {
        (Value::Null, at)
    } else {
        (json!(text), at)
    }
}

fn short_peer(hex_key: &str) -> String {
    let trimmed = hex_key.trim();
    if trimmed.len() >= 8 {
        format!("{}…{}", &trimmed[..4], &trimmed[trimmed.len() - 4..])
    } else if trimmed.is_empty() {
        "Peer".into()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn thread_ids_are_stable_and_order_independent() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(thread_id(&a, &b), thread_id(&b, &a));
        assert_ne!(thread_id(&a, &b), thread_id(&a, &[3u8; 32]));
    }

    #[test]
    fn short_peer_falls_back_cleanly() {
        assert_eq!(short_peer(""), "Peer");
        assert_eq!(short_peer("abcd"), "abcd");
        assert_eq!(short_peer("0123456789abcdef"), "0123…cdef");
    }
}
