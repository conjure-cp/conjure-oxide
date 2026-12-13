use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use conjure_cp::ast::{Literal, Name};
use conjure_cp_cli::utils::conjure::solutions_to_essence;
use conjure_cp_cli::utils::testing::snapshot_solutions;

/// Use the same value spelling across solvers without discarding matrix index domains.
pub fn render_shared_solutions(solutions: &[BTreeMap<Name, Literal>]) -> String {
    let rendered = solutions_to_essence(&snapshot_solutions(solutions));
    if rendered.is_empty() {
        rendered
    } else {
        format!("{}\n", rendered.trim_end())
    }
}

/// Holds one complete solution set while all configurations of a fixture are checked.
#[derive(Default)]
pub struct SharedSolutionSnapshot {
    first: Option<(String, String)>,
    disagreement: bool,
}

impl SharedSolutionSnapshot {
    pub fn record(&mut self, run_label: &str, rendered: String) -> io::Result<()> {
        if let Some((first_label, first)) = &self.first {
            if first != &rendered {
                self.disagreement = true;
                return Err(io::Error::other(format!(
                    "Complete solution sets disagree between {first_label} and {run_label}; \
                     shared solution snapshot was not accepted. See the generated solution files."
                )));
            }
        } else {
            self.first = Some((run_label.to_owned(), rendered));
        }
        Ok(())
    }

    /// Called only after every run succeeds, including trace and reference validation.
    pub fn finish(&self, expected_path: &Path, accept: bool) -> io::Result<()> {
        if self.disagreement {
            return Err(io::Error::other(
                "Cannot publish a shared snapshot after configurations disagreed",
            ));
        }
        let Some((run_label, rendered)) = &self.first else {
            return Ok(());
        };
        if accept {
            fs::write(expected_path, rendered)
        } else {
            let expected = fs::read_to_string(expected_path)?;
            if &expected != rendered {
                return Err(io::Error::other(format!(
                    "Complete solution set from {run_label} does not match {}. \
                     See the generated solution files.",
                    expected_path.display()
                )));
            }
            Ok(())
        }
    }
}
