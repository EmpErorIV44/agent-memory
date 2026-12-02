#!/usr/bin/env python3
"""Measure frozen retrieval labels using a disposable CLI database (stdlib only)."""
import argparse
from contextlib import ExitStack
import hashlib
import json
import math
from pathlib import Path, PurePosixPath
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
CACHE_COUNTERS = ('cache_hits', 'cache_misses', 'cached_vectors_written')


def digest(path):
    checksum = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            checksum.update(block)
    return checksum.hexdigest()


def load_suite(directory):
    cases = json.loads((directory / 'cases.json').read_text(encoding='utf-8'))
    if not isinstance(cases, list) or not cases:
        raise ValueError(f'{directory}: cases must be a nonempty array')
    seen = set()
    for case in cases:
        if not isinstance(case, dict):
            raise ValueError('each case must be an object')
        for key in ('id', 'mode', 'query', 'category', 'rationale'):
            if not isinstance(case.get(key), str) or not case[key].strip():
                raise ValueError(f'missing/non-string {key}')
        if case['id'] in seen or case['mode'] not in ('search', 'context'):
            raise ValueError(f'duplicate id or invalid mode: {case["id"]}')
        seen.add(case['id'])
        for key in ('relevant', 'forbidden'):
            paths = case.get(key)
            if not isinstance(paths, list) or any(not isinstance(p, str) for p in paths):
                raise ValueError(f'{case["id"]}: {key} must be a path array')
            if len(paths) != len(set(paths)):
                raise ValueError(f'{case["id"]}: duplicate {key} path')
            for path in paths:
                pure = PurePosixPath(path)
                if pure.is_absolute() or '..' in pure.parts or '\\' in path or not path.endswith('.md'):
                    raise ValueError(f'unsafe note path: {path}')
                if not (directory / 'notes' / path).is_file():
                    raise ValueError(f'missing labeled note: {path}')
        if set(case['relevant']) & set(case['forbidden']):
            raise ValueError('relevant and forbidden overlap')
        grades = case.get('relevance_grades', {})
        if (not isinstance(grades, dict)
                or any(path not in case['relevant'] or type(grade) is not int or not 1 <= grade <= 5
                       for path, grade in grades.items())):
            raise ValueError('relevance_grades must map relevant paths to integer grades from 1 to 5')
        if 'literal' in case and not isinstance(case['literal'], bool):
            raise ValueError('literal must be boolean')
        budget = case.get('max_tokens', 4000)
        if isinstance(budget, bool) or not isinstance(budget, int) or not 512 <= budget <= 32768:
            raise ValueError('max_tokens must be 512..32768')
    return cases


def score(case, paths):
    paths = list(dict.fromkeys(paths))  # Rank documents, not repeated chunks.
    relevant = set(case['relevant'])
    found = relevant.intersection(paths)
    recall = lambda selected: len(relevant.intersection(selected)) / len(relevant) if relevant else None
    result = {
        'returned_paths': paths,
        'recall_at_5': recall(paths[:5]),
        'recall_at_10': recall(paths[:10]),
        'recall': recall(paths),
        'judged_precision': len(found) / len(paths) if paths else None,
        'reciprocal_rank': next((1 / i for i, p in enumerate(paths, 1) if p in relevant), 0) if relevant else None,
        'missing': sorted(relevant - set(paths)),
        'forbidden_returned': sorted(set(case['forbidden']).intersection(paths)),
    }
    # Empty-relevance cases are negative tests: any return is a miss even when
    # no individually forbidden document was specified.
    result['negative_violation'] = not relevant and bool(paths)
    result['quality_pass'] = not result['forbidden_returned'] and not result['negative_violation'] and (
        not relevant or (result['recall_at_10'] == 1 if case['mode'] == 'search' else result['recall'] == 1)
    )
    return result


def ndcg(case, paths, cutoff):
    grades = dict.fromkeys(case['relevant'], 1)
    grades.update(case.get('relevance_grades', {}))
    if not grades:
        return None

    def discounted_gain(values):
        return sum((2 ** grade - 1) / math.log2(rank + 1)
                   for rank, grade in enumerate(values, 1))

    documents = list(dict.fromkeys(paths))
    actual = discounted_gain(grades.get(path, 0) for path in documents[:cutoff])
    ideal = discounted_gain(sorted(grades.values(), reverse=True)[:cutoff])
    return actual / ideal


def invoke(binary, args, cwd):
    try:
        process = subprocess.run([str(binary), *args], cwd=cwd, text=True,
                                 encoding='utf-8', capture_output=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise RuntimeError(f'CLI launch failed: {error}') from error
    if process.returncode:
        raise RuntimeError(f'CLI exited {process.returncode}: {process.stderr.strip()[:2000]}')
    return process.stdout


class McpSearch:
    """One stdio process per benchmark mode; initialization is timed separately."""

    def __init__(self, stack, binary, args, cwd):
        self.process = stack.enter_context(subprocess.Popen(
            [str(binary), *args], cwd=cwd, text=True, encoding='utf-8',
            stdin=subprocess.PIPE, stdout=subprocess.PIPE))
        stack.callback(self.close)
        self.replies = queue.Queue()
        self.request_id = 0
        threading.Thread(target=self.read_replies, daemon=True).start()
        self.request('initialize', {'protocolVersion': '2025-06-18',
                                    'capabilities': {},
                                    'clientInfo': {'name': 'retrieval-benchmark', 'version': '1'}})
        self.send({'method': 'notifications/initialized'})

    def close(self):
        try:
            self.process.stdin.close()
        except BrokenPipeError:
            pass
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()

    def read_replies(self):
        for line in self.process.stdout:
            self.replies.put(line)
        self.replies.put(None)

    def send(self, message):
        self.process.stdin.write(json.dumps({'jsonrpc': '2.0', **message}) + '\n')
        self.process.stdin.flush()

    def request(self, method, params):
        self.request_id += 1
        self.send({'id': self.request_id, 'method': method, 'params': params})
        try:
            raw = self.replies.get(timeout=120)
        except queue.Empty as error:
            self.process.kill()
            raise RuntimeError(f'MCP {method} timed out') from error
        if raw is None:
            raise RuntimeError(f'MCP closed stdout during {method}')
        reply = json.loads(raw)
        if reply.get('id') != self.request_id or 'error' in reply:
            raise RuntimeError(f'unexpected MCP {method} response: {str(reply)[:800]}')
        return reply['result']

    def search(self, project, mode, case, min_coverage):
        args = {'project': project, 'mode': mode, 'query': case['query'], 'limit': 50,
                'literal': case.get('literal', False),
                'explain': mode in ('semantic', 'hybrid')}
        args.update({key: case[key] for key in ('kind', 'status') if key in case})
        if mode == 'natural' and min_coverage is not None:
            args['min_coverage'] = min_coverage
        result = self.request('tools/call', {'name': 'memory_search', 'arguments': args})
        if result.get('isError'):
            raise RuntimeError(f'MCP memory_search failed: {str(result.get("content"))[:800]}')
        return result['structuredContent']


def validate_entries(entries, note_hashes):
    if not isinstance(entries, list) or any(not isinstance(e.get('path'), str) for e in entries):
        raise ValueError('invalid CLI result entries')
    for entry in entries:
        path = entry['path']
        if path not in note_hashes or entry.get('content_hash') != note_hashes[path]:
            raise ValueError(f'returned note identity outside expected suite or mismatched hash: {path}')


def semantic_cache(payload):
    metadata = payload['semantic']
    if not isinstance(metadata['model_key'], str) or any(
        type(metadata[counter]) is not int or metadata[counter] < 0
        for counter in CACHE_COUNTERS
    ):
        raise ValueError('invalid semantic cache diagnostics')
    return {key: metadata[key] for key in ('model_key', *CACHE_COUNTERS)}


def evaluate(binary, fixtures, search_mode="fts", min_coverage=None, *,
             model_dir=None, benchmark=False, transport='cli', fts_plain=False):
    if transport not in ('cli', 'mcp') or (transport == 'mcp' and not benchmark):
        raise ValueError('MCP transport is available for search benchmarks only')
    if search_mode not in ("fts", "natural", "semantic", "hybrid"):
        raise ValueError("search_mode must be fts, natural, semantic, or hybrid")
    if search_mode in ('semantic', 'hybrid') and model_dir is None:
        raise ValueError(f'{search_mode} requires --model-dir')
    if model_dir is not None:
        model_dir = model_dir.resolve(strict=True)
        if not model_dir.is_dir():
            raise ValueError('--model-dir must be a directory')
    if min_coverage is not None and (search_mode != 'natural' or not 0 <= min_coverage <= 1):
        raise ValueError('min_coverage requires natural mode and a finite value in [0, 1]')
    binary = binary.resolve()
    suites = sorted(p.parent for p in fixtures.glob('*/cases.json'))
    if not suites:
        raise ValueError(f'no suites under {fixtures}')
    loaded = [(suite, load_suite(suite)) for suite in suites]
    version = invoke(binary, ['--version'], ROOT).strip()
    inputs = set()
    for suite, _ in loaded:
        inputs.add(suite / 'cases.json')
        if (suite / 'README.md').is_file():
            inputs.add(suite / 'README.md')
        inputs.update(p for p in (suite / 'notes').rglob('*') if p.is_file())
    hashes = {str(p.relative_to(fixtures)): digest(p) for p in sorted(inputs)}
    report = {'search_mode': search_mode, 'binary_version': version, 'binary_sha256': digest(binary),
              'fixture_sha256': hashes, 'suite_count': len(loaded),
              'note_count': sum(len(list((suite / 'notes').rglob('*.md'))) for suite, _ in loaded),
              'method': 'document deduplication; search top 50 chunks then document ranks; context full returned set',
              'warning': 'Synthetic, author-judged labels; judged_precision treats unlabeled returns as irrelevant and is not proof of irrelevance. Quality misses are not automatically product defects.',
              'cases': []}
    with tempfile.TemporaryDirectory(prefix='agent-memory-retrieval-') as temporary, ExitStack() as stack:
        work = Path(temporary)
        projects = []
        for suite, _ in loaded:
            target = work / suite.name / 'notes'
            shutil.copytree(suite / 'notes', target)
            projects.append({'name': 'bench-' + suite.name, 'sources': [
                {'path': str(target), 'can_read': True, 'can_write': False}]})
        config = work / 'owner.json'
        config.write_text(json.dumps({'version': 1, 'projects': projects}), encoding='utf-8')
        dbargs = ['--database', str(work / 'index.sqlite')]
        invoke(binary, [*dbargs, 'rebuild', '--config', str(config)], work)
        mcp = None
        if transport == 'mcp':
            server_args = [*dbargs, 'mcp']
            for project in projects:
                server_args.extend(['--project', project['name']])
            if search_mode in ('semantic', 'hybrid'):
                server_args.extend(['--semantic-model-dir', str(model_dir)])
            started = time.perf_counter()
            mcp = McpSearch(stack, binary, server_args, work)
            report['startup_ms'] = (time.perf_counter() - started) * 1000
        for suite, cases in loaded:
            project = 'bench-' + suite.name
            note_hashes = {p.relative_to(suite / 'notes').as_posix(): digest(p)
                           for p in (suite / 'notes').rglob('*.md')}
            for case in cases:
                if benchmark and case['mode'] != 'search':
                    continue
                row = {'suite': suite.name, **case}
                try:
                    if case['mode'] == 'search':
                        args = ['search', '--project', project, '--json', '--limit', '50']
                        for key in ('kind', 'status'):
                            if key in case:
                                args.extend(['--' + key, case[key]])
                        effective_mode = 'fts' if case.get('literal') else search_mode
                        search_case = case
                        if fts_plain and effective_mode == 'fts' and not case.get('literal'):
                            terms = re.findall(r'[^\W_]+', case['query'])
                            if not terms:
                                raise ValueError('plain FTS query contains no alphanumeric terms')
                            expression = ' '.join(f'"{term}"' for term in terms)
                            search_case = {**case, 'query': expression}
                            row['effective_query'] = expression
                        if effective_mode != 'fts':
                            args.extend(['--mode', effective_mode])
                            if min_coverage is not None:
                                args.extend(['--min-coverage', str(min_coverage)])
                            if effective_mode in ('semantic', 'hybrid'):
                                args.extend(['--model-dir', str(model_dir)])
                                if benchmark:
                                    args.append('--explain')
                        if case.get('literal'):
                            args.append('--literal')
                        args.extend(['--', search_case['query']])
                        started = time.perf_counter()
                        payload = (mcp.search(project, effective_mode, search_case, min_coverage) if mcp
                                   else json.loads(invoke(binary, [*dbargs, *args], work)))
                        first_ms = (time.perf_counter() - started) * 1000
                        entries = payload['hits'] if isinstance(payload, dict) else payload
                        if benchmark:
                            row['effective_search_mode'] = effective_mode
                            started = time.perf_counter()
                            repeated_payload = (mcp.search(project, effective_mode, search_case, min_coverage) if mcp
                                                else json.loads(invoke(binary, [*dbargs, *args], work)))
                            repeat_ms = (time.perf_counter() - started) * 1000
                            repeated_entries = (repeated_payload['hits'] if isinstance(repeated_payload, dict)
                                                else repeated_payload)
                            validate_entries(repeated_entries, note_hashes)
                            validate_entries(entries, note_hashes)
                            if [e['path'] for e in entries] != [e['path'] for e in repeated_entries]:
                                raise ValueError('ordered search paths changed on repeat')
                            row['latency_ms'] = {'first': first_ms, 'repeat': repeat_ms}
                            row['ndcg_at_5'] = ndcg(case, [e['path'] for e in entries], 5)
                            row['ndcg_at_10'] = ndcg(case, [e['path'] for e in entries], 10)
                            if effective_mode in ('semantic', 'hybrid'):
                                row['semantic_cache'] = {
                                    'first': semantic_cache(payload),
                                    'repeat': semantic_cache(repeated_payload)}
                                if row['semantic_cache']['first']['model_key'] != row['semantic_cache']['repeat']['model_key']:
                                    raise ValueError('semantic model identity changed on repeat')
                    else:
                        budget = case.get('max_tokens', 4000)
                        args = ['context', '--project', project, '--max-tokens', str(budget), '--', case['query']]
                        payload = json.loads(invoke(binary, [*dbargs, *args], work))
                        entries = payload['entries']
                        row['context_diagnostics'] = {key: payload.get(key) for key in (
                            'max_tokens', 'estimated_tokens', 'omitted_count', 'omitted_accepted_constraints', 'budget_method', 'warnings')}
                        row['context_diagnostics']['truncated_excerpts'] = sum(bool(e.get('excerpt_truncated')) for e in entries)
                        row['context_diagnostics']['reasons'] = [e.get('reason') for e in entries]
                        actual_bytes = len(json.dumps(payload, ensure_ascii=False, separators=(',', ':')).encode('utf-8'))
                        row['context_diagnostics']['actual_compact_json_bytes'] = actual_bytes
                        if not isinstance(payload.get('estimated_tokens'), int) or payload['estimated_tokens'] > budget or actual_bytes > budget:
                            raise ValueError('context budget diagnostic missing or exceeded')
                    validate_entries(entries, note_hashes)
                    row.update(score(case, [e['path'] for e in entries]))
                except (OSError, RuntimeError, ValueError, KeyError, TypeError, AttributeError) as error:
                    row['error'] = str(error)
                    row['quality_pass'] = False
                report['cases'].append(row)
    report['summary'] = summarize(report['cases'])
    if min_coverage is not None:
        report['min_coverage'] = min_coverage
    report['by_suite'] = {suite.name: summarize([r for r in report['cases'] if r['suite'] == suite.name])
                          for suite, _ in loaded}
    return report


def summarize(rows):
    groups = {}
    for mode in ('search', 'context'):
        selected = [r for r in rows if r['mode'] == mode]
        ok = [r for r in selected if 'error' not in r]
        def mean(key):
            values = [r[key] for r in ok if r.get(key) is not None]
            return sum(values) / len(values) if values else None
        groups[mode] = {'cases': len(selected), 'errors': len(selected) - len(ok),
                        'quality_passes': sum(r['quality_pass'] for r in ok),
                        'mean_recall_at_5': mean('recall_at_5'), 'mean_recall_at_10': mean('recall_at_10'),
                        'mean_recall': mean('recall'), 'mean_reciprocal_rank': mean('reciprocal_rank'),
                        'mean_judged_precision': mean('judged_precision'),
                        'forbidden_violations': sum(bool(r['forbidden_returned']) for r in ok),
                        'negative_violations': sum(r['negative_violation'] for r in ok)}
    return groups


def markdown(report):
    def cell(value):
        return str(value).replace('|', '\\|').replace('\n', ' ')
    lines = ['# Synthetic retrieval evaluation', '', report['binary_version'], '', f"Search mode: {report.get('search_mode', 'fts')} (literal cases retain phrase mode)", '', report['warning'], '',
             '| Suite | Case | Mode | Recall@5 | Recall@10 | Recall | Forbidden | Error |',
             '| --- | --- | --- | --- | --- | --- | --- | --- |']
    for row in report['cases']:
        values = [row['suite'], row['id'], row['mode'], row.get('recall_at_5'), row.get('recall_at_10'),
                  row.get('recall'), ', '.join(row.get('forbidden_returned', [])), row.get('error', '')]
        lines.append('| ' + ' | '.join(cell(v) for v in values) + ' |')
    lines.extend(['', '## Aggregate metrics', '', '```json', json.dumps(report['summary'], indent=2), '```', '',
                  'Full rankings, labels, context diagnostics, and SHA256 fingerprints are in the companion JSON report.', ''])
    return '\n'.join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/agent-memory')
    parser.add_argument('--fixtures', type=Path, default=ROOT / 'tests/retrieval')
    parser.add_argument('--output', type=Path, help='JSON file; companion Markdown uses the .md suffix')
    parser.add_argument('--fail-on-miss', action='store_true')
    parser.add_argument('--search-mode', choices=['fts', 'natural', 'semantic', 'hybrid'], default='fts')
    parser.add_argument('--min-coverage', type=float)
    parser.add_argument('--model-dir', type=Path, help='explicit local model for semantic/hybrid')
    args = parser.parse_args(argv)
    try:
        if args.model_dir is None:
            report = evaluate(args.binary, args.fixtures.resolve(), args.search_mode, args.min_coverage)
        else:
            report = evaluate(args.binary, args.fixtures.resolve(), args.search_mode,
                              args.min_coverage, model_dir=args.model_dir)
        report['min_coverage'] = args.min_coverage
        if args.output:
            if args.output.suffix != '.json':
                raise ValueError('--output must end in .json')
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
            args.output.with_suffix('.md').write_text(markdown(report), encoding='utf-8')
        print(json.dumps(report['summary'] if args.output else report, ensure_ascii=False, indent=2))
        if any('error' in r for r in report['cases']):
            return 2
        if args.fail_on_miss and any(not r['quality_pass'] for r in report['cases']):
            return 1
        return 0
    except (ValueError, OSError, RuntimeError) as error:
        print(f'evaluation failed: {error}', file=sys.stderr)
        return 2


if __name__ == '__main__':
    sys.exit(main())
