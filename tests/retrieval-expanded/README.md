# Expanded bilingual retrieval judgments

This synthetic suite has 20 notes and 112 fixed search cases. Each note has
one direct terminology query, one same-language paraphrase, one cross-language
question, one exact case-sensitive symbol as written in the note, and one
literal file-path query. Each project has six negative cases, including hard
negatives that share vocabulary with the notes. The corpus contains same-domain
decoys across authentication, billing, storage, downloads, and delivery.

The en and ru directories identify document language. Cross-language case
categories encode query-to-document direction. File paths are lexical literal
controls in every mode. Single-token symbols participate in all four modes.
Label judgments were assigned from the fictional policies before running
retrieval. Unlabeled documents may still be useful on a partial query.

Run scripts/benchmark-search-modes.py with --fixtures tests/retrieval-expanded.
