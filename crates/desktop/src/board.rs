//! The notifications on the screen of a system that calls us with the answers (Windows and macOS): what is under
//! which key, what replaces what, and whose answer still counts. The system itself only shows and removes.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::sync::{Mutex, mpsc};

use crate::{
    Sentence, Unavailable,
    notifications::{
        Activated, BODY_LIMIT, BUTTON_LIMIT, MOST_SHOWN, Notification, NotificationKey, Pressed,
        TITLE_LIMIT,
    },
};

/// The longest the system may take for one of them.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How many answers wait for the daemon.
const QUEUE: usize = 64;

/// What is shown, cut to its limits, as plain text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Text {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) button: Option<String>,
}

/// Where the user's answer to one notification goes.
#[derive(Debug, Clone)]
pub(crate) struct Answers {
    key: NotificationKey,
    button: bool,
    /// Whether it is still on the screen.
    counts: Arc<AtomicBool>,
    sender: mpsc::Sender<Activated>,
}

impl Answers {
    /// The user pressed it. Nothing comes of one that was replaced or withdrawn, or of a button it does not have.
    pub(crate) fn pressed(&self, pressed: Pressed) {
        if !self.counts.load(Ordering::Acquire) || (pressed == Pressed::Button && !self.button) {
            return;
        }
        let activated = Activated {
            key: self.key.clone(),
            pressed,
            token: None,
        };
        if self.sender.try_send(activated).is_err() {
            tracing::warn!("nobody takes the answer to a notification");
        }
    }

    /// The user closed it.
    pub(crate) fn closed(&self) {
        self.counts.store(false, Ordering::Release);
    }
}

/// The system's part. Both may wait for it.
pub(crate) trait Screen: Send + Sync + 'static {
    /// Shows `text` under `tag`, in place of what is there.
    fn show(&self, tag: &str, text: &Text, answers: Answers) -> Result<(), Unavailable>;
    /// Removes what is under `tag`, if it is there.
    fn remove(&self, tag: &str) -> Result<(), Unavailable>;
}

struct Shown {
    key: NotificationKey,
    tag: String,
    counts: Arc<AtomicBool>,
}

/// Oldest first.
#[derive(Default)]
struct Shelf {
    shown: Vec<Shown>,
    /// Tags are numbers: a key may be longer than what Windows takes.
    last: u64,
}

/// What is on the screen.
pub(crate) struct Board<S> {
    screen: Arc<S>,
    /// Whose turn it is with the system: what is shown, replaced and withdrawn stays in order.
    shelf: Arc<Mutex<Shelf>>,
    sender: mpsc::Sender<Activated>,
}

impl<S: Screen> Board<S> {
    pub(crate) fn new(screen: S) -> (Self, mpsc::Receiver<Activated>) {
        let (sender, receiver) = mpsc::channel(QUEUE);
        let board = Self {
            screen: Arc::new(screen),
            shelf: Arc::default(),
            sender,
        };
        (board, receiver)
    }

    pub(crate) async fn show(
        &self,
        key: NotificationKey,
        notification: &Notification,
    ) -> Result<(), Unavailable> {
        let button = notification.button.as_deref();
        let text = Text {
            title: notification.title.to_text(TITLE_LIMIT),
            body: notification.body.to_text(BODY_LIMIT),
            button: button.map(|button| Sentence::from(button).to_text(BUTTON_LIMIT)),
        };
        let sender = self.sender.clone();
        self.turn(move |screen, shelf| {
            shelf
                .shown
                .retain(|shown| shown.counts.load(Ordering::Acquire));
            let before = shelf.shown.iter().position(|shown| shown.key == key);
            let tag = if let Some(place) = before {
                shelf.shown[place].tag.clone()
            } else {
                shelf.last += 1;
                shelf.last.to_string()
            };
            let answers = Answers {
                key: key.clone(),
                button: text.button.is_some(),
                counts: Arc::new(AtomicBool::new(true)),
                sender,
            };
            let counts = Arc::clone(&answers.counts);
            screen.show(&tag, &text, answers)?;
            if let Some(place) = before {
                shelf
                    .shown
                    .remove(place)
                    .counts
                    .store(false, Ordering::Release);
            }
            shelf.shown.push(Shown { key, tag, counts });
            if shelf.shown.len() > MOST_SHOWN {
                let oldest = shelf.shown.remove(0);
                if let Err(reason) = take_away(screen, &oldest) {
                    tracing::debug!(%reason, "an old notification could not be withdrawn");
                }
            }
            Ok(())
        })
        .await
        .inspect_err(|reason| tracing::info!(%reason, "a notification could not be shown"))
    }

    pub(crate) async fn withdraw(&self, key: NotificationKey) -> Result<(), Unavailable> {
        self.turn(move |screen, shelf| {
            let place = shelf.shown.iter().position(|shown| shown.key == key);
            place.map_or(Ok(()), |place| {
                take_away(screen, &shelf.shown.remove(place))
            })
        })
        .await
    }

    pub(crate) async fn withdraw_all(&self) {
        let all = self.turn(|screen, shelf| {
            let mut result = Ok(());
            for shown in shelf.shown.drain(..) {
                // One that fails keeps none of the others there.
                let taken = take_away(screen, &shown);
                result = result.and(taken);
            }
            result
        });
        if let Err(reason) = all.await {
            tracing::debug!(%reason, "not every notification could be withdrawn");
        }
    }

    /// Does `work` when its turn comes, where waiting for the system stops nothing else. It is done also when nobody
    /// waits for it any more.
    async fn turn(
        &self,
        work: impl FnOnce(&S, &mut Shelf) -> Result<(), Unavailable> + Send + 'static,
    ) -> Result<(), Unavailable> {
        let not_answering = || Unavailable::NotAnswering {
            service: "the system's notifications",
        };
        let screen = Arc::clone(&self.screen);
        let my_turn = Arc::clone(&self.shelf).lock_owned();
        let done = tokio::spawn(async move {
            let mut mine = my_turn.await;
            tokio::task::spawn_blocking(move || work(&screen, &mut mine)).await
        });
        match tokio::time::timeout(CALL_TIMEOUT, done).await {
            Ok(Ok(Ok(result))) => result,
            _ => Err(not_answering()),
        }
    }
}

fn take_away(screen: &impl Screen, shown: &Shown) -> Result<(), Unavailable> {
    shown.counts.store(false, Ordering::Release);
    screen.remove(&shown.tag)
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Mutex as Lock};

    use super::*;

    /// A screen that keeps what it is told.
    #[derive(Default, Clone)]
    struct Paper(Arc<Lock<Drawn>>);

    #[derive(Default)]
    struct Drawn {
        now: BTreeMap<String, (Text, Answers)>,
        all: Vec<Answers>,
        broken: bool,
    }

    impl Screen for Paper {
        fn show(&self, tag: &str, text: &Text, answers: Answers) -> Result<(), Unavailable> {
            let mut drawn = self.0.lock().unwrap();
            if drawn.broken {
                return Err(Unavailable::Missing { service: "paper" });
            }
            drawn.all.push(answers.clone());
            drawn.now.insert(tag.to_owned(), (text.clone(), answers));
            Ok(())
        }

        fn remove(&self, tag: &str) -> Result<(), Unavailable> {
            self.0.lock().unwrap().now.remove(tag);
            Ok(())
        }
    }

    impl Paper {
        fn titles(&self) -> Vec<String> {
            let drawn = self.0.lock().unwrap();
            drawn
                .now
                .values()
                .map(|(text, _)| text.title.clone())
                .collect()
        }

        fn answers(&self, number: usize) -> Answers {
            self.0.lock().unwrap().all[number].clone()
        }
    }

    fn key(name: &str) -> NotificationKey {
        NotificationKey::new(name).unwrap()
    }

    fn says(title: &str, button: Option<&str>) -> Notification {
        Notification {
            title: Sentence::from(title),
            body: Sentence::from("body"),
            button: button.map(ToOwned::to_owned),
            quiet: false,
        }
    }

    #[tokio::test]
    async fn only_what_is_on_the_screen_is_answered() {
        let paper = Paper::default();
        let (board, mut answers) = Board::new(paper.clone());
        board
            .show(key("a"), &says("first", Some("Review")))
            .await
            .unwrap();
        board.show(key("a"), &says("second", None)).await.unwrap();
        assert_eq!(paper.titles(), ["second"]);

        paper.answers(0).pressed(Pressed::Button);
        paper.answers(1).pressed(Pressed::Button);
        assert!(
            answers.try_recv().is_err(),
            "it was replaced, or has no button"
        );
        paper.answers(1).pressed(Pressed::Notification);
        let answer = answers.try_recv().unwrap();
        assert_eq!(
            (answer.key, answer.pressed),
            (key("a"), Pressed::Notification)
        );

        board.withdraw(key("a")).await.unwrap();
        board.withdraw(key("a")).await.unwrap();
        assert_eq!(paper.titles(), [""; 0]);
        paper.answers(1).pressed(Pressed::Notification);
        assert!(answers.try_recv().is_err(), "it was withdrawn");
    }

    #[tokio::test]
    async fn one_the_user_closed_is_shown_anew() {
        let paper = Paper::default();
        let (board, _answers) = Board::new(paper.clone());
        board.show(key("a"), &says("first", None)).await.unwrap();
        paper.answers(0).closed();
        board.show(key("a"), &says("second", None)).await.unwrap();
        let tags: Vec<String> = paper.0.lock().unwrap().now.keys().cloned().collect();
        assert_eq!(tags, ["1", "2"], "not in place of what is gone");
    }

    #[tokio::test]
    async fn the_oldest_goes_when_there_are_too_many() {
        let paper = Paper::default();
        let (board, _answers) = Board::new(paper.clone());
        for number in 0..=MOST_SHOWN {
            let title = number.to_string();
            board.show(key(&title), &says(&title, None)).await.unwrap();
        }
        let titles = paper.titles();
        assert_eq!(titles.len(), MOST_SHOWN);
        assert!(!titles.contains(&"0".to_owned()));
        board.withdraw_all().await;
        assert_eq!(paper.titles(), [""; 0]);
    }

    #[tokio::test]
    async fn one_that_cannot_be_shown_leaves_what_was_there() {
        let paper = Paper::default();
        let (board, mut answers) = Board::new(paper.clone());
        board.show(key("a"), &says("first", None)).await.unwrap();
        paper.0.lock().unwrap().broken = true;
        let refused = board.show(key("a"), &says("second", None)).await;
        assert!(matches!(refused, Err(Unavailable::Missing { .. })));
        paper.answers(0).pressed(Pressed::Notification);
        assert!(answers.try_recv().is_ok());
    }
}
