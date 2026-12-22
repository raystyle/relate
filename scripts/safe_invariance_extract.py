"""Extract (setup statements, test statements) per scenario from Gherkin feature
files, as the JSON-lines scenarios `make safe-invariance` runs with safe mode
off and on (relate_test_support::safe_invariance).

Usage: safe_invariance_extract.py FEATURES_DIR OUT.jsonl

Scenarios that need parameters or a named graph are skipped and counted.
Scenario Outlines are expanded over their Examples rows."""
import sys, re, json, glob, collections
root = sys.argv[1]; out = open(sys.argv[2], 'w')
skipped = collections.Counter(); n = 0
def docstring(lines, i):
    # lines[i] is the step line; docstring begins at next non-empty line == '"""'
    j = i + 1
    while j < len(lines) and not lines[j].strip(): j += 1
    if j >= len(lines) or lines[j].strip() != '"""': return None, i
    j += 1; buf = []
    while lines[j].strip() != '"""': buf.append(lines[j]); j += 1
    return '\n'.join(buf).strip(), j
for f in sorted(glob.glob(root + '/**/*.feature', recursive=True)):
    lines = open(f, encoding='utf-8').read().split('\n')
    scen = None; bg = []; scenarios = []; i = 0; in_bg = False; outline = None; examples = None
    def flush():
        global scen
        if scen: scenarios.append(scen)
        scen = None
    while i < len(lines):
        s = lines[i].strip()
        if s.startswith('Background:'): flush(); in_bg = True; cur = {'name': 'bg', 'setup': [], 'tests': [], 'skip': None}; bgc = cur; scen = None
        elif s.startswith('Scenario Outline:') or s.startswith('Scenario:'):
            if in_bg: bg = bgc; in_bg = False
            flush(); scen = {'name': s.split(':', 1)[1].strip(), 'setup': [], 'tests': [], 'skip': None, 'outline': s.startswith('Scenario Outline'), 'examples': None}
        elif s.startswith('Examples:'):
            hdr = None; rows = []; j = i + 1
            while j < len(lines) and lines[j].strip().startswith('|') or (j < len(lines) and not lines[j].strip()):
                if lines[j].strip().startswith('|'):
                    cells = [c.strip() for c in lines[j].strip().strip('|').split('|')]
                    if hdr is None: hdr = cells
                    else: rows.append(dict(zip(hdr, cells)))
                j += 1
            scen['examples'] = rows; i = j - 1
        else:
            tgt = bgc if in_bg else scen
            if tgt is not None:
                m = re.match(r'(Given|When|Then|And|But)\s+(.*)', s)
                if m:
                    step = m.group(2)
                    if step.startswith('having executed:'):
                        d, i = docstring(lines, i); (d and tgt['setup'].append(d))
                    elif step.startswith('executing query:') or step.startswith('executing control query:'):
                        d, i = docstring(lines, i); (d and tgt['tests'].append(d))
                    elif step.startswith('parameters are:') or step.startswith('parameter values are'):
                        tgt['skip'] = 'params'
                    elif re.match(r'the .* graph', step) or step.startswith('the binary-tree') :
                        tgt['skip'] = 'named-graph'
                    elif step.startswith('an empty graph') or step.startswith('any graph') or step.startswith('no side effects') or step.startswith('the result') or step.startswith('a ') or step.startswith('the side effects') or step.startswith('no ') :
                        pass
        i += 1
    flush()
    for sc in scenarios:
        setup = (bg['setup'] if bg else []) + sc['setup']; tests = (bg['tests'] if bg else []) + sc['tests']
        skip = sc['skip'] or (bg['skip'] if bg else None)
        if skip: skipped[skip] += 1; continue
        if not tests: skipped['no-query'] += 1; continue
        variants = [(setup, tests)]
        if sc.get('outline'):
            ex = sc.get('examples') or []
            variants = []
            for row in ex:
                sub = lambda t: re.sub(r'<(\w+)>', lambda m: row.get(m.group(1), m.group(0)), t)
                variants.append(([sub(x) for x in setup], [sub(x) for x in tests]))
        for k, (su, te) in enumerate(variants):
            out.write(json.dumps({'file': f.replace(root, ''), 'name': sc['name'], 'variant': k, 'setup': su, 'tests': te}) + '\n'); n += 1
print('scenarios', n, 'skipped', dict(skipped))
