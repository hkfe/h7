//! The service over a real accounts.toml in a temporary home and a fake in
//! place of the providers' programs.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_accounts::{AccountsFile, Around, MARKER, NewAccount, PaidBy};
use h7_services_api::pb::accounts as a;
use h7_services_api::rt::BoxFuture;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_accounts::{
    ASK_LIMIT, AT_ONCE, Accounts, Answer, AskLogin, Billing, Change, FRESH, READ, State, USE,
};
use prost::Message;

const PLAN: Answer = Answer {
    state: State::LoginSaved,
    billing: Billing::Plan,
};
const OUT: Answer = Answer {
    state: State::SignedOut,
    billing: Billing::Unknown,
};

/// Stands for the providers' programs.
struct Programs {
    answer: Mutex<Answer>,
    /// What was asked: the backend and the folder.
    asked: Mutex<Vec<(String, Option<PathBuf>)>>,
    takes: Mutex<Duration>,
    now: AtomicUsize,
    most: AtomicUsize,
}

struct Fake(Arc<Programs>);

struct Running(Arc<Programs>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.now.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AskLogin for Fake {
    fn ask(&self, backend: &str, folder: Option<PathBuf>) -> BoxFuture<'static, Answer> {
        let me = self.0.clone();
        me.asked.lock().unwrap().push((backend.to_owned(), folder));
        Box::pin(async move {
            let now = me.now.fetch_add(1, Ordering::SeqCst) + 1;
            let _running = Running(me.clone());
            me.most.fetch_max(now, Ordering::SeqCst);
            let takes = *me.takes.lock().unwrap();
            tokio::time::sleep(takes).await;
            *me.answer.lock().unwrap()
        })
    }
}

struct Rig {
    env: TestEnv,
    file: AccountsFile,
    programs: Arc<Programs>,
    svc: Arc<Accounts>,
}

fn rig() -> Rig {
    let env = TestEnv::new();
    let programs = Arc::new(Programs {
        answer: Mutex::new(PLAN),
        asked: Mutex::default(),
        takes: Mutex::default(),
        now: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
    });
    let file = AccountsFile::new(&env.home());
    let backends = vec!["claude".into(), "codex".into()];
    let svc = Accounts::new(file.clone(), backends, Arc::new(Fake(programs.clone())));
    Rig {
        env,
        file,
        programs,
        svc: Arc::new(svc),
    }
}

impl Rig {
    fn add(&self, backend: &str, name: &str) -> String {
        let new = NewAccount {
            backend,
            name,
            folder: None,
            main: None,
            around: Around::default(),
        };
        self.file.add(&new).unwrap().id.to_string()
    }

    fn sign_in(&self, id: &str) {
        let count = self.file.update(|a| a.begin_login(id)).unwrap();
        self.file.update(|a| a.end_login(id, count)).unwrap();
    }

    fn ready(&self, backend: &str, name: &str) -> String {
        let id = self.add(backend, name);
        self.sign_in(&id);
        id
    }

    fn user(&self) -> CallCtx {
        self.env.i0(&[READ, USE])
    }

    async fn call<R: Message + Default>(
        &self,
        ctx: &CallCtx,
        method: &str,
        req: impl Message,
    ) -> Result<R, h7_services_api::rt::ServiceError> {
        let got = unary(self.svc.dispatch(ctx, method, &req.encode_to_vec())).await;
        got.map(|b| R::decode(b.as_slice()).unwrap())
    }

    async fn list(&self, backend: Option<&str>) -> Vec<a::AccountInfo> {
        let backend = backend.map(str::to_owned);
        let req = a::ListRequest { backend };
        let got: a::ListReply = self.call(&self.env.i0(&[READ]), "list", req).await.unwrap();
        got.accounts
    }

    async fn check(&self, backend: Option<&str>) -> Vec<a::AccountInfo> {
        let backend = backend.map(str::to_owned);
        let req = a::CheckRequest { backend };
        let got: a::CheckReply = self.call(&self.user(), "check", req).await.unwrap();
        got.accounts
    }

    fn asked(&self) -> usize {
        self.programs.asked.lock().unwrap().len()
    }
}

fn state<'a>(all: &'a [a::AccountInfo], id: &str) -> &'a str {
    &all.iter().find(|i| i.id == id).unwrap().state
}

#[tokio::test]
async fn any_number_of_accounts_is_listed_with_main_first_and_nothing_started() {
    let r = rig();
    let mut ids = vec!["claude".to_owned()];
    for n in 0..5 {
        ids.push(r.ready("claude", &format!("Work {n}")));
    }
    let codex = r.add("codex", "Lab");
    r.file.update(|a| a.set_default(&ids[2])).unwrap();
    let all = r.list(None).await;
    let shown: Vec<&str> = all.iter().map(|i| i.id.as_str()).collect();
    ids.extend(["codex".to_owned(), codex.clone()]);
    assert_eq!(shown, ids);
    assert_eq!(
        (all[0].name.as_str(), all[6].name.as_str()),
        ("Main", "Main")
    );
    let defaults: Vec<&str> = (all.iter().filter(|i| i.is_default))
        .map(|i| i.id.as_str())
        .collect();
    assert_eq!(defaults, [ids[2].as_str(), "codex"]);
    assert_eq!(
        (state(&all, &ids[1]), state(&all, &codex)),
        ("unknown", "not_ready")
    );
    assert_eq!(r.list(Some("codex")).await.len(), 2);
    assert!(r.list(Some("other")).await.is_empty());
    assert_eq!(r.asked(), 0);
    // Nothing returned says where a login is.
    let folder = r.file.read().unwrap().get(&ids[1]).unwrap().folder.clone();
    let text = format!("{all:?}");
    assert!(!text.contains(folder.to_str().unwrap()) && !text.contains("folder"));
}

#[tokio::test]
async fn a_login_that_cannot_be_used_says_why_and_no_program_is_asked() {
    let r = rig();
    let [gone, bare, removed] = ["Gone", "Bare", "Removed"].map(|n| r.ready("claude", n));
    let new = r.add("claude", "New");
    let folder = |id: &str| r.file.read().unwrap().get(id).unwrap().folder.clone();
    std::fs::remove_dir_all(folder(&gone)).unwrap();
    std::fs::remove_file(folder(&bare).join(MARKER)).unwrap();
    r.file.update(|a| a.remove(&removed)).unwrap();
    let all = r.check(Some("claude")).await;
    for (id, want) in [
        (&gone, "missing"),
        (&bare, "missing"),
        (&removed, "missing"),
        (&new, "not_ready"),
    ] {
        assert_eq!(state(&all, id), want);
    }
    assert!(all.iter().find(|i| i.id == removed).unwrap().removed);
    assert_eq!(state(&all, "claude"), "login_saved");
    let asked = r.programs.asked.lock().unwrap().clone();
    assert_eq!(asked, [("claude".to_owned(), None)]);
}

#[tokio::test(start_paused = true)]
async fn an_answer_is_shared_kept_a_minute_and_shown_by_list() {
    let r = rig();
    let work = r.ready("claude", "Work");
    *r.programs.takes.lock().unwrap() = Duration::from_secs(1);
    let claude = Some("claude");
    // Three at once ask each login once.
    let (a, b, c) = tokio::join!(r.check(claude), r.check(claude), r.check(claude));
    assert!(a == b && b == c);
    assert_eq!(
        (a[1].state.as_str(), a[1].billing.as_str()),
        ("login_saved", "plan")
    );
    assert_eq!(r.asked(), 2);
    assert_eq!(r.list(claude).await, a);

    *r.programs.answer.lock().unwrap() = OUT;
    tokio::time::advance(FRESH - Duration::from_secs(2)).await;
    assert_eq!(state(&r.check(claude).await, &work), "login_saved");
    assert_eq!(r.asked(), 2);
    tokio::time::advance(Duration::from_secs(3)).await;
    assert_eq!(state(&r.check(claude).await, &work), "signed_out");
    assert_eq!(r.asked(), 4);
    // A new sign-in is asked about at once, and until then nothing is known.
    r.sign_in(&work);
    assert_eq!(state(&r.list(claude).await, &work), "unknown");
    *r.programs.answer.lock().unwrap() = PLAN;
    assert_eq!(state(&r.check(claude).await, &work), "login_saved");
    assert_eq!(r.asked(), 5, "Main's answer is still fresh");
}

#[tokio::test(start_paused = true)]
async fn a_program_that_hangs_is_given_up_and_few_run_at_once() {
    let r = rig();
    for n in 0..AT_ONCE {
        r.ready("claude", &format!("A{n}"));
    }
    *r.programs.takes.lock().unwrap() = ASK_LIMIT * 10;
    let all = r.check(Some("claude")).await;
    assert!(all.iter().all(|i| i.state == "unknown"), "{all:?}");
    assert_eq!(r.programs.most.load(Ordering::SeqCst), AT_ONCE);
    assert_eq!(
        r.programs.now.load(Ordering::SeqCst),
        0,
        "none is left running"
    );
    // That counts as an answer too: a stuck program is not started on and on.
    let before = r.asked();
    r.check(Some("claude")).await;
    // The first ones are older than a minute only if the round took that long.
    assert!(r.asked() <= before + AT_ONCE);
}

#[tokio::test]
async fn the_default_and_agreements_are_written_and_unknown_accounts_refused() {
    let r = rig();
    let work = r.ready("claude", "Work");
    let user = r.user();
    let set = |account: &str| a::SetDefaultRequest {
        account: account.to_owned(),
    };
    let agree = |from: &str, to: &str, on| a::AgreeRequest {
        from: from.to_owned(),
        to: to.to_owned(),
        on,
    };
    r.call::<a::SetDefaultReply>(&user, "set_default", set(&work))
        .await
        .unwrap();
    assert_eq!(r.file.read().unwrap().default_for("claude"), work);
    r.call::<a::SetDefaultReply>(&user, "set_default", set("claude"))
        .await
        .unwrap();
    assert_eq!(r.file.read().unwrap().default_for("claude"), "claude");
    for bad in ["claude.zzzzzzzz", "other", "", "Work"] {
        let e = r
            .call::<a::SetDefaultReply>(&user, "set_default", set(bad))
            .await
            .unwrap_err();
        assert_eq!(e.code, "h7/account_unknown", "{bad}");
    }
    let unfinished = r.add("claude", "Lab");
    let e = r
        .call::<a::SetDefaultReply>(&user, "set_default", set(&unfinished))
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/account_not_ready");
    assert_eq!(r.file.read().unwrap().default_for("claude"), "claude");

    for _twice in 0..2 {
        r.call::<a::AgreeReply>(&user, "agree", agree("claude", &work, true))
            .await
            .unwrap();
    }
    let book = r.file.read().unwrap();
    assert!(book.has_agreed("claude", &work) && !book.has_agreed(&work, "claude"));
    assert_eq!(book.agreed().len(), 1);
    for _twice in 0..2 {
        r.call::<a::AgreeReply>(&user, "agree", agree("claude", &work, false))
            .await
            .unwrap();
    }
    assert!(r.file.read().unwrap().agreed().is_empty());
    let to = agree("claude", "claude.zzzzzzzz", true);
    let e = r
        .call::<a::AgreeReply>(&user, "agree", to)
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/account_unknown");
}

#[tokio::test]
async fn a_damaged_list_is_an_error_without_its_path_and_never_written_over() {
    let r = rig();
    r.ready("claude", "Work");
    std::fs::write(r.file.path(), "version = [").unwrap();
    let path = r.file.path().to_str().unwrap().to_owned();
    for ctx in [r.user(), r.env.i0(&[READ])] {
        let req = a::ListRequest::default();
        let e = r.call::<a::ListReply>(&ctx, "list", req).await.unwrap_err();
        assert_eq!(e.code, "h7/account_list_unreadable");
        assert!(!e.message.contains(&path) && !e.next.contains(&path));
    }
    let set = a::SetDefaultRequest {
        account: "claude".into(),
    };
    assert!(
        r.call::<a::SetDefaultReply>(&r.user(), "set_default", set)
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(r.file.path()).unwrap(),
        "version = ["
    );
}

/// Waits until `told` holds something and takes it.
async fn next(told: &Mutex<Vec<Vec<Change>>>) -> Vec<Change> {
    for _ in 0..1000 {
        if let Some(first) = told.lock().unwrap().pop() {
            return first;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no change was told");
}

/// `h7 account` has no connection: it asks through the home.
#[tokio::test]
async fn a_command_learns_whether_the_server_can_read_a_login() {
    let r = rig();
    let work = r.add("claude", "Work");
    let watch = tokio::spawn(r.svc.clone().watch(r.svc.seen(None), |_| {}));
    r.file.ask_server(&work).unwrap();
    let mut word = None;
    for _ in 0..1000 {
        word = r.file.answered(&work);
        if word.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    watch.abort();
    // It was added and never signed in.
    assert_eq!(word.as_deref(), Some("not_ready"));
    assert_eq!((r.file.asked(), r.file.answered(&work)), (None, None));
}

#[tokio::test]
async fn every_change_is_told_whoever_makes_it() {
    let r = rig();
    let told: Arc<Mutex<Vec<Vec<Change>>>> = Arc::default();
    let sink = told.clone();
    let first = r.svc.seen(None);
    let tell = move |changes: &[Change]| sink.lock().unwrap().push(changes.to_vec());
    let watch = tokio::spawn(r.svc.clone().watch(first, tell));

    // From outside, as `h7 account` or an editor.
    let work = r.add("claude", "Work");
    assert_eq!(next(&told).await, [Change::Accounts]);
    // A sign-in is for clients only, not a notice.
    r.sign_in(&work);
    assert_eq!(next(&told).await, []);
    r.file.update(|a| a.set_default(&work)).unwrap();
    assert_eq!(next(&told).await, [Change::Default]);
    // Through the service: at once.
    let agree = a::AgreeRequest {
        from: "claude".into(),
        to: work.clone(),
        on: true,
    };
    r.call::<a::AgreeReply>(&r.user(), "agree", agree)
        .await
        .unwrap();
    assert_eq!(next(&told).await, [Change::Agreements]);
    let payer = PaidBy {
        account: work.clone(),
        file: "/p/settings.json".into(),
        sets: "apiKeyHelper".into(),
    };
    r.file.update(|a| a.accept_payer(payer)).unwrap();
    assert_eq!(next(&told).await, [Change::Payers]);
    // A login's state is part of the list.
    r.check(None).await;
    assert_eq!(next(&told).await, []);
    // Broken and mended: the change in between is not lost.
    let good = std::fs::read_to_string(r.file.path()).unwrap();
    std::fs::write(r.file.path(), "version = [").unwrap();
    assert_eq!(next(&told).await, []);
    std::fs::write(r.file.path(), good).unwrap();
    r.file.update(|a| a.rename(&work, "Office")).unwrap();
    assert_eq!(next(&told).await, [Change::Accounts]);
    watch.abort();
    // No text names an account.
    for change in [
        Change::Accounts,
        Change::Default,
        Change::Agreements,
        Change::Payers,
    ] {
        assert!(!change.text().contains("Office"));
    }
}

/// Fifty accounts whose program takes 2.5 s: a client's call ends after 30 s.
#[tokio::test(start_paused = true)]
async fn fifty_accounts_are_checked_within_one_call() {
    let r = rig();
    for n in 0..50 {
        r.ready("claude", &format!("Client {n}"));
    }
    *r.programs.takes.lock().unwrap() = Duration::from_millis(2500);
    let at = tokio::time::Instant::now();
    let all = r.check(Some("claude")).await;
    assert!(all.iter().all(|i| i.state == "login_saved"));
    assert!(at.elapsed() < Duration::from_secs(30), "{:?}", at.elapsed());
}

/// Every one takes too long: the check answers in time all the same, and the
/// next ones go on where it stopped.
#[tokio::test(start_paused = true)]
async fn a_check_answers_in_time_with_what_is_known_so_far() {
    let r = rig();
    let count = AT_ONCE * 5;
    for n in 1..count {
        r.ready("claude", &format!("Client {n}"));
    }
    *r.programs.takes.lock().unwrap() = ASK_LIMIT - Duration::from_secs(1);
    let mut saved = 0;
    for _ in 0..3 {
        let at = tokio::time::Instant::now();
        let all = r.check(Some("claude")).await;
        assert!(at.elapsed() < Duration::from_secs(30), "{:?}", at.elapsed());
        assert_eq!(r.programs.now.load(Ordering::SeqCst), 0);
        let now = all.iter().filter(|i| i.state == "login_saved").count();
        assert!(now > saved, "{now} after {saved}");
        saved = now;
    }
    assert_eq!(saved, count);
}
