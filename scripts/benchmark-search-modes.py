#!/usr/bin/env python3
"""Compare FTS, natural, semantic, and hybrid search on frozen judgments."""
import argparse
import importlib.util
import json
import math
from pathlib import Path
import statistics
import sys

ROOT = Path(__file__).resolve().parents[1]
MODES = ('fts', 'natural', 'semantic', 'hybrid')
spec = importlib.util.spec_from_file_location('retrieval', ROOT / 'scripts/evaluate-retrieval.py')
retrieval = importlib.util.module_from_spec(spec)
spec.loader.exec_module(retrieval)


def model_hashes(directory):
    files = sorted(path for path in directory.rglob('*') if path.is_file())
    if not files:
        raise ValueError('--model-dir has no local files')
    return {path.relative_to(directory).as_posix(): retrieval.digest(path) for path in files}


def slice_metrics(rows):
    metrics = retrieval.summarize(rows)['search']
    measured = [row for row in rows if 'error' not in row]
    for key in ('ndcg_at_5', 'ndcg_at_10'):
        values = [row[key] for row in measured if row[key] is not None]
        metrics[f'mean_{key}'] = statistics.fmean(values) if values else None
    metrics['latency_ms'] = {}
    for phase in ('first', 'repeat'):
        samples = sorted(row['latency_ms'][phase] for row in measured)
        metrics['latency_ms'][phase] = {
            'calls': len(samples),
            'median': statistics.median(samples) if samples else None,
            'p95': samples[math.ceil(.95 * len(samples)) - 1] if samples else None,
        }
    cache_rows = [row['semantic_cache'] for row in measured if 'semantic_cache' in row]
    if cache_rows:
        metrics['semantic_cache'] = {
            phase: {key: sum(row[phase][key] for row in cache_rows)
                    for key in retrieval.CACHE_COUNTERS}
            for phase in ('first', 'repeat')
        }
        metrics['semantic_cache']['measured_queries'] = len(cache_rows)
    return metrics


def mode_metrics(rows):
    categories = sorted({row['category'] for row in rows})
    suites = sorted({row['suite'] for row in rows})
    return {
        'all': slice_metrics(rows),
        'non_literal': slice_metrics([row for row in rows if not row.get('literal')]),
        'by_suite': {suite: slice_metrics([row for row in rows if row['suite'] == suite])
                     for suite in suites},
        'by_category': {category: slice_metrics([row for row in rows if row['category'] == category])
                        for category in categories},
        'by_suite_and_category': {
            suite: {category: slice_metrics([row for row in rows
                                             if row['suite'] == suite and row['category'] == category])
                    for category in sorted({row['category'] for row in rows if row['suite'] == suite})}
            for suite in suites
        },
    }


def benchmark(binary, fixtures, model_dir, modes=MODES, *, transport='cli', min_cases=1,
              fts_plain=False):
    binary = binary.resolve(strict=True)
    if any(mode in ('semantic', 'hybrid') for mode in modes):
        if model_dir is None:
            raise ValueError('semantic or hybrid comparison requires --model-dir')
        model_dir = model_dir.resolve(strict=True)
        if not model_dir.is_dir():
            raise ValueError('--model-dir must be a directory')
        initial_model_hashes = model_hashes(model_dir)
    else:
        initial_model_hashes = {}

    initial_binary_hash = retrieval.digest(binary)
    fixture_hashes = None
    binary_version = None
    cache_model_keys = set()
    matrix = {}
    case_count = 0
    for mode in modes:
        evaluated = retrieval.evaluate(binary, fixtures, mode, model_dir=model_dir,
                                       benchmark=True, transport=transport, fts_plain=fts_plain)
        if initial_binary_hash != evaluated['binary_sha256'] or initial_binary_hash != retrieval.digest(binary):
            raise ValueError('binary changed during comparison')
        if fixture_hashes is None:
            fixture_hashes = evaluated['fixture_sha256']
            binary_version = evaluated['binary_version']
        if fixture_hashes != evaluated['fixture_sha256']:
            raise ValueError('fixtures changed during comparison')
        rows = evaluated['cases']
        case_count = len({' '.join(row['query'].casefold().split()) for row in rows})
        if case_count < min_cases:
            raise ValueError(f'expected at least {min_cases} unique queries, found {case_count}')
        cache_model_keys.update(
            row['semantic_cache']['first']['model_key'] for row in rows if 'semantic_cache' in row)
        matrix[mode] = {'metrics': mode_metrics(rows), 'cases': rows}
        if transport == 'mcp':
            matrix[mode]['startup_ms'] = evaluated['startup_ms']
    if initial_model_hashes and initial_model_hashes != model_hashes(model_dir):
        raise ValueError('local model files changed during comparison')
    if len(cache_model_keys) > 1:
        raise ValueError('local model identity changed during comparison')
    return {
        'binary_version': binary_version,
        'binary_sha256': initial_binary_hash,
        'fixture_sha256': fixture_hashes,
        'model_files_sha256': initial_model_hashes,
        'semantic_model_key': next(iter(cache_model_keys), None),
        'transport': transport,
        'unique_queries': case_count,
        'method': {
            'rank': 'first unique documents from up to 50 ranked chunks',
            'ndcg': 'explicit relevance grades or binary gains; negatives omitted',
            'latency': ('persistent MCP wall time, startup measured separately' if transport == 'mcp'
                        else 'CLI wall time including process startup; first attempt and immediate repeat'),
            'cache': 'one disposable database per mode, reused across cases and repeats',
            'literal': 'literal cases retain FTS in every mode',
            'fts_input': ('quote each alphanumeric term and retain implicit AND' if fts_plain
                          else 'pass raw expressions unchanged'),
        },
        'modes': matrix,
    }


def markdown(report):
    def number(value):
        return f'{value:.3f}' if value is not None else '—'

    lines = [
        '# Retrieval search modes', '', report['binary_version'], '',
        'Non-literal headline metrics exclude fixed FTS phrase controls.', '',
        '| Mode | Slice | Cases | Errors | Recall@5 | MRR | nDCG@10 | Negative returns | First p95 ms | Repeat p95 ms |',
        '| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
    ]
    for mode, item in report['modes'].items():
        slices = item['metrics']
        for name, run in [('non-literal', slices['non_literal']), *slices['by_suite'].items()]:
            values = [
                mode, name.replace('|', '\\|'), run['cases'], run['errors'],
                number(run['mean_recall_at_5']), number(run['mean_reciprocal_rank']),
                number(run['mean_ndcg_at_10']), run['negative_violations'],
                number(run['latency_ms']['first']['p95']), number(run['latency_ms']['repeat']['p95']),
            ]
            lines.append('| ' + ' | '.join(map(str, values)) + ' |')
    lines.extend(['', 'The JSON report includes category slices, cache counters and complete case rankings.',
                  'Labels are synthetic and incomplete. ' + report['method']['latency'] + '.', ''])
    return '\n'.join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/agent-memory')
    parser.add_argument('--fixtures', type=Path, default=ROOT / 'tests/retrieval')
    parser.add_argument('--model-dir', type=Path)
    parser.add_argument('--modes', nargs='+', choices=MODES, default=MODES)
    parser.add_argument('--transport', choices=('cli', 'mcp'), default='cli')
    parser.add_argument('--min-cases', type=int, default=1)
    parser.add_argument('--fts-plain', action='store_true',
                        help='quote each word in non-literal FTS cases while retaining implicit AND')
    parser.add_argument('--output', required=True, type=Path, help='JSON output, plus companion Markdown')
    args = parser.parse_args(argv)
    try:
        if len(args.modes) != len(set(args.modes)):
            raise ValueError('--modes must not contain duplicates')
        if args.output.suffix != '.json':
            raise ValueError('--output must end in .json')
        if args.min_cases < 1:
            raise ValueError('--min-cases must be positive')
        report = benchmark(args.binary, args.fixtures.resolve(), args.model_dir, args.modes,
                           transport=args.transport, min_cases=args.min_cases,
                           fts_plain=args.fts_plain)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
        summary = markdown(report)
        args.output.with_suffix('.md').write_text(summary, encoding='utf-8')
        print(summary)
        return 2 if any(item['metrics']['all']['errors'] for item in report['modes'].values()) else 0
    except (ValueError, OSError, RuntimeError) as error:
        print(f'benchmark failed: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
