"""Offline data consistency check. This file does not run GPUI or a search engine."""
import json
import re
from pathlib import Path

BASE = Path(__file__).resolve().parent
F = BASE / 'fixtures'
def check(condition, label):
    if not condition:
        raise ValueError(label)

def read_json(name):
    return json.loads((F / name).read_text(encoding='utf-8'))

def valid(oid):
    return bool(re.fullmatch(r'[0-9a-f]{40}', oid))

def main():
    z, tests = read_json('zed.json'), read_json('acceptance.json')
    check(z['format']=='gpui-graph.zed.v1', 'wrong data version')
    check(tests['format']=='gpui-graph.acceptance.v1', 'wrong test version')
    cases = {c['id']: c for c in z['cases']}
    sizes = {k:(len(v['commits']), len(v['evidence'])) for k,v in cases.items()}
    check(sizes=={'selection':(14,6),'receipts':(40,4),'highlights':(28,3),'clipboard':(18,4)}, 'case size')
    commits = {r['oid']:r for c in cases.values() for r in c['commits']}
    check(len(commits)==100, 'commit identity collision')
    evidence = {e['id']:e for c in cases.values() for e in c['evidence']}
    check(len(evidence)==17, 'duplicate evidence')
    index={k[:7]:k for k in commits}
    check(len(index)==100,'ambiguous short keys in this fixed example')
    pr={p['number']:p for p in z['pull_requests']}
    spans = {s['id']: s for s in z['passages']}
    path_keys = {}
    merge_count = 0
    pairs = 0
    for case in cases.values():
        ids = {row['oid'] for row in case['commits']}
        tips = [case['tip']]
        if 'topic' in case:
            tips.append(case['topic']['tip'])
        check(case['focus'] in ids, 'missing selection')
        check(set(tips) <= ids, 'tip outside case')
        reachable, visiting, outside = set(), set(), set()
        def walk(k):
            if k not in ids:
                outside.add(k)
                return
            check(k not in visiting, 'cycle')
            if k in reachable:
                return
            visiting.add(k)
            for parent in commits[k]['parents']:
                walk(parent)
            visiting.remove(k)
            reachable.add(k)
        for tip in tips:
            walk(tip)
        check(reachable==ids and len(outside)==1 and outside.isdisjoint(commits), 'history boundary')
        for k in ids:
            r = commits[k]
            check(all(map(valid,[k,r['tree'],*r['parents']])), 'malformed full OID')
            if len(r['parents']) > 1:
                merge_count += 1
                check([a['parent'] for a in r['comparisons']]==r['parents'],'parent ordering')
            for a in r.get('comparisons',[]):
                pairs += 1
                check(a['parent'] in r['parents'], 'unrelated comparison')
                if a['parent'] in commits:
                    same = commits[a['parent']]['tree']==r['tree']
                    check(same == (not a['paths']), 'tree/path mismatch')
                for path in a['paths']:
                    path_keys.setdefault('path:'+path,set()).add('commit:'+k)
        keys = {e['id'] for e in case['evidence']} | {'commit:'+k for k in ids}
        keys |= {key for key,span in spans.items() if span['oid'] in ids}
        for e in case['evidence']:
            if 'commit' in e:
                check(e['commit'] in ids,'evidence points outside sample')
            if 'passage' in e:
                check(e['passage'] in keys,'broken passage')
        for edge in case['links']:
            check({edge['source_id'],edge['target_id']} <= keys, 'broken evidence endpoint')
            check(edge['relation']!='parent','evidence cannot supply Git parents')
            check(edge['evidence_url'].startswith('https://github.com/zed-industries/zed/'),'external source')
    check(merge_count==5 and pairs==30,'changed comparison coverage')
    for p in pr.values():
        check(bool(p['landed'])==bool(p['merged_at']), 'incorrect merge result')
        if p['landed']:
            check(p['landed'] in commits, 'missing landed commit')
    def parents(k):
        return [p[:7] for p in commits[index[k]]['parents']]
    check(parents('9bf75d5')==['d551a5f'],'result has one parent')
    check(pr[63322]['head']==index['bf8152b'] and pr[63322]['landed']==index['9bf75d5'], 'PR identity')
    check(not pr[61666]['landed'] and not pr[67263]['landed'],'closed alternatives')
    check(parents('bf8152b')==['13fc525'] and parents('13fc525')==['ace2932'] and parents('ace2932')==['b699054'],'proposal')
    check(evidence['review:6020488479']['reviewed_tip']==index['bf8152b'],'review source')
    span=spans['code:selected-sha']
    check(valid(span['blob']) and span['oid']==index['9bf75d5'] and span['lines_inclusive']==[2412,2423], 'passage identity')
    change=cases['selection']['replay']
    check(commits[change['tip_after']]['parents']==[change['tip_before']], 'replay step')
    check(change['retain']==index['9bf75d5'] and parents('d5b6a7f')==['78edf1d'], 'replay selection')
    check(parents('fb3a190')==['0a2d2aa','40980ed'],'early merge parents')
    check([len(x['paths']) for x in commits[index['fb3a190']]['comparisons']]==[12,0],'empty compare')
    cursor='d67bbfd'
    for _ in range(38):
        cursor=parents(cursor)[0]
    check(cursor=='c66312b','receipts gap')
    check(pr[65420]['created_at'] < min(pr[n]['created_at'] for n in (65502,65504)),'proposal chronology')
    check(pr[48416]['landed']==index['dd6f327'] and pr[48433]['landed']==index['0dd09b6'],'reversal')
    check('commit:'+index['0dd09b6'] in path_keys['path:crates/multi_buffer/src/multi_buffer.rs'],'relanding path')
    print('OK   4 windows, 100 commits, 5 merges, 30 comparisons and 17 evidence records')
    extra={o['key']:o for o in tests['extra_objects']}
    allowed={'commit:'+k for k in commits}|set(evidence)|set(path_keys)|{k for k,v in extra.items() if v.get('accessible', True)}
    for q in tests['search']:
        check(set(q['expected']) <= allowed, 'unknown or restricted search target')
        check((q['action']=='none')==(not q['expected']), 'empty expectation')
        if q['action']=='choose':
            check(len(q['expected'])>1,'missing disambiguation')
        if 'known_changes' in q:
            check(set(q['known_changes'])<=path_keys[q['expected'][0]],'path revisions')
    icons=[k for group in tests['glyph_keys'].values() for k in group]
    check(len(icons)==len(set(icons))==28,'glyph catalog')
    check(all(x['glyph'] in icons for x in tests['icons']),'unknown glyph')
    check(all(r['subject'] in icons for r in evidence.values()), 'missing subject variant')
    for step in tests['journey']:
        if 'expect' in step:
            check(step['expect'] in allowed,'unknown journey destination')
    check((len(tests['search']),len(tests['icons']))==(20,22),'test vector count')
    print('OK   Targets for 20 search cases, 22 icon cases and the return journey resolve')
    print('Data only. Run the native application to verify behavior and performance.')

if __name__=='__main__':
    main()

