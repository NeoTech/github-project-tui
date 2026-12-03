use crate::app::App;
use crate::gh::{Gh, RepoInfo};

pub fn app() -> App {
    App::new(
        Gh::fake("gh-not-used"),
        RepoInfo {
            default_branch: "main".into(),
        },
    )
}
