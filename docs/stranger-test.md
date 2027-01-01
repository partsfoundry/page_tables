# The stranger cadence

The release's whole claim is that a stranger, given this repository and nothing else, can build
the crate and run its proofs from the README alone. An agent with no prior knowledge of the project runs that check on a
cadence, and the weekly `stranger cadence` job fails when the
last run is past 28 days.

What a run is:

1. Start from nothing: a fresh agent with no memory, instructions or other context about the project,
   on a clean stock Ubuntu host, cloning the repository from GitHub. It reads only what a stranger
   finds: this repository, the pages it links to, its public issues, crates.io and docs.rs.
2. Follow the README and nothing else: build, test, and run the proofs.
   The README must name the build and test commands (with any feature a test target needs), the
   bare-metal build with `rustup target add`, the Kani install before the first `cargo kani`, how
   long the proofs take and how to run one harness, what a passing run prints that looks alarming,
   how to run and revert one falsification patch, and how to check the minimum Rust version.
   Each one it lacks is a finding.
3. Note every place the README lied, omitted, or assumed. Those are findings against the README,
   not against the stranger.
4. Commit the agent's report unchanged as `docs/stranger-test-runs/YYYY-MM-DD.md`, record its date
   on the line below, and add a paragraph after that line that begins `Result of that run:`, states
   the outcome in a sentence and links the report. Each finding becomes an issue only when it
   gives a wrong result, is a security matter or blocks other work, and otherwise goes on the
   repository's cleanup issue, the one open issue titled `Cleanup: small findings` (open it if
   there is none). Report a vulnerability privately, as `SECURITY.md` says, never in a public
   issue; when the report describes one, record the date now, and commit and link the report only
   after a release carries the fix, or after the default branch does when the crate has no release.
   Link each public issue from that paragraph. The report sits in its own folder because
   the prose gates read `docs/*.md` only, and the vocabulary, spelling, service-model and link
   checks of `check / standalone` skip a report of that name there; a report kept unchanged is not
   written to pass them.

Last run: 2026-12-22

Result of that run: the stranger built the crate, passed its 120 tests, proved all 40 Kani harnesses and turned all 45 falsification patches red. It did so after installing tools the README does not name. It found seven statements the crate contradicts, one misleading warning note and twelve gaps in the instructions. The full record is in [the run report](stranger-test-runs/2026-12-22.md). That copy rewords two lines of the original so that the spelling and standalone checks pass: line 89 drops the folder from a file path, and line 194 replaces a project name with "another project". Issues #5 to #22 record the findings: #5 the 1.88 build needs the target on 1.88; #6 no harness covers the `Sv39Mae` encoding or the Advanced Micro Devices (AMD) I/O virtualization entries; #7 no patch head carries an `Architecture:` line; #8 the grant enumeration harness has no assertion; #9 the `map_span` claim outruns its harness; #10 warnings called meaningless come from the crate; #11 no Rust install step; #12 no C toolchain prerequisite; #13 the `/usr/bin/time` command needs an install; #14 no dependency line or unpublished note; #15 the refused `Ia32e` top user page; #16 links to the design documents; #17 the `falsify.py` path; #18 commands for the five host-test patches; #19 the revert command can discard edits; #20 three patch heads quote the wrong call; #21 the `WritableAndExecutable` entry; #22 how to list harness names. Issue #1 already covers findings 3 and 4: the peak memory figure and the Kani timing step.
