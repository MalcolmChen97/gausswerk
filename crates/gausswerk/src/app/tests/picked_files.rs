//! The dialogs plugins ask for files and folders to read with
//! ([`gw_plugin_api::Request::OpenFiles`], `OpenFolder`).

use std::io::Read as _;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use gw_plugin_api::{
    Answer, EditorContext, FrameHook, PickedFiles, Plugin, Registry, Request, RequestId,
};

use super::*;

/// A plugin that asks for `requests`, one a frame, and hands over the answers.
struct Asks {
    requests: std::sync::Mutex<Vec<Request>>,
    answers: Sender<Option<PickedFiles>>,
}

struct AskHook {
    requests: std::vec::IntoIter<Request>,
    waiting: Option<RequestId>,
    answers: Sender<Option<PickedFiles>>,
}

impl Plugin for Asks {
    fn id(&self) -> &str {
        "test.asks"
    }

    fn name(&self) -> &str {
        "Asks"
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_frame_hook(AskHook {
            requests: std::mem::take(&mut *self.requests.lock().unwrap()).into_iter(),
            waiting: None,
            answers: self.answers.clone(),
        });
    }
}

impl FrameHook for AskHook {
    fn frame(&mut self, _: &egui::Context, ctx: &mut EditorContext<'_>) {
        if self.waiting.is_none()
            && let Some(request) = self.requests.next()
        {
            let id = RequestId::new();
            self.waiting = Some(id);
            ctx.ask(id, request);
        }
    }

    fn answered(&mut self, id: RequestId, answer: Answer, _: &mut EditorContext<'_>) {
        assert_eq!(self.waiting.take(), Some(id));
        let picked = answer.into_picked().expect("a pick's answer");
        self.answers.send(picked).unwrap();
    }
}

/// The app with a plugin that asks for `requests`, before any is answered.
fn asking(
    requests: Vec<Request>,
) -> Option<(
    Harness<'static, GausswerkApp>,
    Receiver<Option<PickedFiles>>,
)> {
    let (answers, answered) = channel();
    let app = crate::Gausswerk::default().plugin(Asks {
        requests: requests.into(),
        answers,
    });
    Some((empty_harness_of(app)?, answered))
}

#[test]
fn a_plugin_reads_the_folder_and_files_the_user_picks() {
    let dir = temp_path("picked");
    let _ = std::fs::remove_dir_all(&dir);
    let deep = dir.join("images/left");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("0001.txt"), "first").unwrap();

    let folder = || Request::OpenFolder {
        title: "Choose a capture".into(),
    };
    let files = || Request::OpenFiles {
        description: "Text files".into(),
        extensions: vec!["txt".into()],
        several: true,
    };
    let requests = vec![folder(), files(), folder(), files(), folder()];
    let (mut harness, answers) = or_skip!(asking(requests));

    // What the dialogs were asked for, and what the user picks in turn: the
    // last time around they cancel, or pick a folder that has gone.
    let mut folders = vec![Some(dir.join("gone")), None, Some(dir.clone())];
    let mut picks: Vec<Vec<PathBuf>> = vec![vec![], vec![deep.join("0001.txt")]];
    let pickers = &mut harness.state_mut().pickers;
    pickers.folder = Box::new(move |title| {
        assert_eq!(title, "Choose a capture");
        folders.pop().unwrap()
    });
    pickers.files = Box::new(move |filter| {
        assert_eq!((&*filter.description, filter.several), ("Text files", true));
        assert_eq!(filter.extensions, ["txt"]);
        picks.pop().unwrap()
    });
    harness.state_mut().set_cloud("test".into(), grid_cloud());
    harness.run_steps(12);

    let read = |picked: &PickedFiles, path: &str| {
        let mut text = String::new();
        picked
            .open(path)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    let folder = answers.try_recv().unwrap().expect("a folder");
    assert_eq!(folder.folders("images").unwrap(), ["left"]);
    assert_eq!(folder.files("images/left").unwrap(), ["0001.txt"]);
    assert_eq!(read(&folder, "images/left/0001.txt"), "first");
    let files = answers.try_recv().unwrap().expect("a file");
    assert_eq!(files.files("").unwrap(), ["0001.txt"]);
    assert_eq!(read(&files, "0001.txt"), "first");
    for _ in 0..3 {
        assert_eq!(answers.try_recv().unwrap(), None);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
