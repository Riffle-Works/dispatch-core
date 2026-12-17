# Docs in a folder of a repo

Repos already hold their docs. A project's team docs can now live as
Markdown files in a folder of its repo (`docs/`), or of another registered
project's repo, instead of in the core. This plan is built (task
t-f146e7d1).

## Done when

`doc.list`, `doc.get`, `doc.create`, `doc.save` and `doc.edit` round-trip
through a folder of a temp repo, an edit made outside Dispatch shows up, a
path out of the repo is refused, and `just check` passes.

## Decisions

1. **The source is this machine's choice**, stored beside the project
   registry it points into: `doc.source.set <folder> [--from <project>]`,
   `doc.source.get`. No folder: the core keeps the docs again. Only a person
   chooses.
2. **The folder is mirrored, not replaced.** The core keeps a library for
   the folder (`folder_docs`), so revisions, links, status, review and
   proposals work as for docs it stores. Every read and write first reads
   the folder again (`docs::folder::reconcile`): a new file is a new doc, a
   changed file a `sync` revision by `repo`, a file gone takes its doc with
   it. A file found in the repo needs no review; agent text carried in an
   earlier revision stays unreviewed.
3. **Files and the tree.** Each `.md` file is a doc, its slug from its path
   (`guide/setup.md` is `guide-setup`). `guide.md` and the folder `guide/`
   are a doc and its pages. A folder with no `guide.md` takes its
   `README.md` or `index.md` as its page, or shows an empty page whose file
   is not written yet. Siblings go in file-name order. Hidden names are
   left out.
4. **Titles** are the first heading, else the file name (`getting-started`
   reads `Getting started`). A title set through Dispatch is written as the
   file's first heading when it would not read back otherwise.
5. **Writes go through the same rules**, then the new head is written to
   its file. An agent's edit to an accepted doc is a proposal, and the file
   changes only when a person approves it. A new doc's file goes in its
   parent's folder as `<slug>.md`.
6. **Nothing is committed.** Each summary carries `file {path,
   uncommitted}`, `uncommitted` from `git status` (null when git could not
   say, and in the snapshot, which does not ask).
7. **Moving, renaming and deleting a folder doc are refused**: do it to the
   file in the repo, and Dispatch follows (a renamed file is a new doc).
8. **Paths cannot lead out.** The folder is relative, has no `.`/`..`
   parts and must resolve inside the repo. Files are read without following
   symlinks (symlinks are listed in `skipped`), and written as a fresh file
   renamed over the old, through folders checked to be real folders.
9. **Import copies, it does not move.** `doc.source.import` writes each
   non-archived core team doc into the folder, pages into their parent's
   folder, keeps status and links, and leaves any file already there alone.

## Steps and their tests

| Step | Test |
| --- | --- |
| Layout, titles, reconcile, export (pure) | `crates/docs/tests/folder.rs` |
| Round trip, outside edits, review rules, refusals, import | `methods/doc/folder_tests.rs` |

## Not done

The app's "Where docs live" picker is its own dispatch-app task. A file
renamed outside Dispatch loses its history and links (it is a new doc).
`doc.publish` still makes a task to copy a core doc into the repo.
