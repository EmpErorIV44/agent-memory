#!/usr/bin/env python3
"""Compare rejection thresholds on calibration and independent held-out queries."""
import argparse
from contextlib import ExitStack
import importlib.util
import json
import math
from pathlib import Path
import shutil
import tempfile

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('retrieval', ROOT / 'scripts/evaluate-retrieval.py')
retrieval = importlib.util.module_from_spec(spec)
spec.loader.exec_module(retrieval)


def read(path):
    return json.loads(path.read_text(encoding='utf-8'))


def write(path, payload):
    path.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def collect(binary, fixtures, model, top_k):
    suites = sorted(path.parent for path in fixtures.glob('*/cases.json'))
    if not suites:
        raise ValueError(f'no suites under {fixtures}')
    cases = []
    hashes = {}
    with tempfile.TemporaryDirectory(prefix='agent-memory-relevance-') as temporary, ExitStack() as stack:
        work = Path(temporary)
        projects = []
        for suite in suites:
            target = work / suite.name / 'notes'
            shutil.copytree(suite / 'notes', target)
            projects.append({'name': 'bench-' + suite.name, 'sources': [
                {'path': str(target), 'can_read': True, 'can_write': False}]})
            hashes[suite.name] = {p.relative_to(target).as_posix(): retrieval.digest(p)
                                  for p in target.rglob('*.md')}
        config = work / 'owner.json'
        write(config, {'version': 1, 'projects': projects})
        db = ['--database', str(work / 'index.sqlite')]
        retrieval.invoke(binary, [*db, 'rebuild', '--config', str(config)], work)
        args = [*db, 'mcp', '--semantic-model-dir', str(model)]
        for project in projects:
            args.extend(['--project', project['name']])
        client = retrieval.McpSearch(stack, binary, args, work)
        model_key = None
        for suite in suites:
            for case in retrieval.load_suite(suite):
                if case['mode'] != 'search' or case.get('literal'):
                    continue
                params = {'project': 'bench-' + suite.name, 'mode': 'semantic',
                          'query': case['query'], 'limit': top_k, 'explain': True}
                params.update({key: case[key] for key in ('kind', 'status') if key in case})
                result = client.request('tools/call', {'name': 'memory_search', 'arguments': params})
                if result.get('isError'):
                    raise RuntimeError(f'MCP search error in {case["id"]}: {result["content"]}')
                payload = result['structuredContent']
                hits = payload['hits']
                retrieval.validate_entries(hits, hashes[suite.name])
                for hit in hits:
                    value = hit['explanation']['cosine_similarity']
                    if type(value) not in (float, int) or not math.isfinite(value):
                        raise ValueError(f'invalid cosine similarity in {case["id"]}')
                key = payload['semantic']['model_key']
                if model_key is not None and model_key != key:
                    raise ValueError('embedding model identity changed')
                model_key = key
                cases.append({'suite': suite.name, **case, 'hits': hits})
    return {'binary_sha256': retrieval.digest(binary), 'model_key': model_key,
            'top_k': top_k, 'cases': cases}


def rows(dataset, external=None):
    expected = {(case['suite'], case['id']) for case in dataset['cases']}
    if len(expected) != len(dataset['cases']):
        raise ValueError('duplicate benchmark case')
    index = None if external is None else {
        (row['suite'], row['id']): {item['chunk_id']: item['rerank_score'] for item in row['hits']}
        for row in external['cases']}
    if index is not None and set(index) != expected:
        raise ValueError('external scores do not match candidate cases')
    result = []
    for case in dataset['cases']:
        key = case['suite'], case['id']
        if index is not None and set(index[key]) != {hit['chunk_id'] for hit in case['hits']}:
            raise ValueError(f'external scores do not match chunks for {key}')
        scored = [(hit['path'], hit['explanation']['cosine_similarity'] if index is None else
                   index[key][hit['chunk_id']]) for hit in case['hits']]
        if any(type(score) not in (int, float) or not math.isfinite(score)
               for _, score in scored):
            raise ValueError(f'invalid score for {key}')
        result.append((case, sorted(scored, key=lambda item: -item[1])))
    return result


def metrics(data, threshold):
    positive = negative = complete = false_accepts = cross = cross_complete = 0
    for case, scored in data:
        relevant = set(case['relevant'])
        paths = list(dict.fromkeys(path for path, score in scored
                                   if threshold is None or score >= threshold))
        if relevant:
            found = relevant.issubset(paths[:5])
            positive += 1
            complete += found
            if case['category'] in ('ru-to-en', 'en-to-ru'):
                cross += 1
                cross_complete += found
        else:
            negative += 1
            false_accepts += bool(paths)
    return {'positives': positive, 'complete_at_5': complete, 'negatives': negative,
            'false_accepts': false_accepts, 'cross_language': cross,
            'cross_complete_at_5': cross_complete}


def compare(calibration, holdout):
    base = metrics(calibration, None)
    if not base['positives'] or not base['negatives']:
        raise ValueError('calibration requires positive and negative cases')
    thresholds = sorted({score for _, scored in calibration for _, score in scored})
    if thresholds:
        thresholds.append(math.nextafter(thresholds[-1], math.inf))
    candidates = [(None, base), *((t, metrics(calibration, t)) for t in thresholds)]
    eligible = [(t, m) for t, m in candidates
                if m['complete_at_5'] >= math.ceil(.95 * base['complete_at_5'])
                and m['cross_complete_at_5'] >= math.ceil(.95 * base['cross_complete_at_5'])]
    threshold, selected = min(eligible, key=lambda item: (
        item[1]['false_accepts'], -item[1]['complete_at_5'], -item[1]['cross_complete_at_5'],
        item[0] if item[0] is not None else -math.inf))
    return {'threshold': threshold, 'calibration_ungated': base, 'calibration_gated': selected,
            'holdout_ungated': metrics(holdout, None), 'holdout_gated': metrics(holdout, threshold)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    gather = commands.add_parser('collect')
    for name in ('binary', 'fixtures', 'model-dir', 'output'):
        gather.add_argument('--' + name, type=Path, required=True)
    gather.add_argument('--top-k', type=int, default=10, choices=range(1, 51))
    score = commands.add_parser('compare')
    for name in ('calibration', 'holdout', 'cross-calibration', 'cross-holdout', 'output'):
        score.add_argument('--' + name, type=Path, required=name in ('calibration', 'holdout', 'output'))
    args = parser.parse_args()
    if args.command == 'collect':
        write(args.output, collect(args.binary.resolve(strict=True), args.fixtures.resolve(strict=True),
                                   args.model_dir.resolve(strict=True), args.top_k))
        return
    calibration, holdout = read(args.calibration), read(args.holdout)
    if calibration['model_key'] != holdout['model_key'] or calibration['top_k'] != holdout['top_k']:
        parser.error('calibration and holdout must use the same model and candidate limit')
    comparison = {'e5': compare(rows(calibration), rows(holdout))}
    if bool(args.cross_calibration) != bool(args.cross_holdout):
        parser.error('provide both cross-encoder score files')
    if args.cross_calibration:
        comparison['cross_encoder'] = compare(rows(calibration, read(args.cross_calibration)),
                                              rows(holdout, read(args.cross_holdout)))
    write(args.output, comparison)
    print(json.dumps(comparison, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
