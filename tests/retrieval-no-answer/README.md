# Bilingual no-answer holdout

This independent synthetic corpus contains 10 notes and 80 held-out search
queries. Each language suite has 20 answerable questions and 20 hard negative
questions. A negative asks for a specific policy detail absent from all
documents even when the surrounding topic is documented. Some questions switch
languages relative to the document.

Judgments were set from the authored text before search. An empty relevant array
means no corpus entry answers the question. Topical overlap alone does not make
a note relevant. Use this suite to check generalization after selecting search
thresholds on separate data, without adjusting its labels to the observed ranks.

Pass `--fixtures tests/retrieval-no-answer` to the retrieval benchmark.
