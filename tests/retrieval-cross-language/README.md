# Cross-language retrieval and exact identifiers

These fictional notes and labels are separate from the frozen retrieval baseline.
The `en` and `ru` suites are named for the language of the documents. The
`ru-to-en` and `en-to-ru` categories carry cross-language questions. File path
controls use literal FTS for every mode. Symbol searches also measure ranking
with the selected retrieval mode when the symbol is a single safe FTS term.

Run the search-mode benchmark with `--fixtures tests/retrieval-cross-language`.
The labels specify evidence needed to answer each question. Grades distinguish a
primary answer from useful supporting references.
