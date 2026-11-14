"""Plot recorded summaries; run with: uv run --with matplotlib python plot.py."""
import json
from pathlib import Path

import matplotlib

matplotlib.use('Agg')
import matplotlib.pyplot as plt

root = Path(__file__).resolve().parent
move = json.loads((root / 'results-20261114-repeat/summary.json').read_text())
policy = json.loads((root / 'results-20261114-policy/summary.json').read_text())
keys = json.loads((root.parent / 'poc5/results-20261114-repeat/summary.json').read_text())
groups = [
    ('PoC 3: Dock IPC round trip', 'Milliseconds', [
        ('Single move, direct', move['move-1-']['rtt_ms']),
        ('Single move, transaction', move['move-0-']['rtt_ms']),
        ('20 windows: move + system alpha', move['batch-']['rtt_ms']),
        ('20 windows: order out + system alpha', policy['order-alpha-']['rtt_ms']),
    ], 1),
    ('PoC 5: callback decision only', 'Microseconds', [
        ('Synthetic: consumed', keys['processing_ns']['synthetic_consumed']),
        ('Synthetic: passed through', keys['processing_ns']['synthetic_passed']),
        ('Physical: matched binding', keys['processing_ns']['physical_bound']),
    ], .001),
]
fig, axes = plt.subplots(2, 1, figsize=(10, 6.4), layout='constrained')
for ax, (title, unit, rows, scale) in zip(axes, groups):
    for y, (_, metrics) in enumerate(rows):
        ax.plot([metrics['median'] * scale, metrics['maximum'] * scale], [y, y], color='#b6c4cf', lw=2)
    for field, label, marker, color in [
        ('median', 'Median', 'o', '#087f8c'),
        ('p95', 'p95', 's', '#e39d28'),
        ('maximum', 'Maximum', '|', '#b64455'),
    ]:
        ax.scatter([m[field] * scale for _, m in rows], range(len(rows)), label=label, marker=marker, color=color, s=50, zorder=3)
    ax.set_yticks(range(len(rows)), [f'{label}  (N={m["N"]})' for label, m in rows])
    ax.invert_yaxis()
    ax.set_xlim(left=0)
    ax.set_xlabel(unit)
    ax.set_title(title, loc='left', weight='bold')
    ax.grid(axis='x', alpha=.2)
    ax.spines[['top', 'right']].set_visible(False)
    ax.legend(loc='lower right', bbox_to_anchor=(1, 1.01), ncols=3, frameon=False, fontsize=8)
fig.suptitle('macOS 26.2 / Apple M5 — recorded latency, not a visibility guarantee', fontsize=11)
fig.savefig(root / 'latencies-3-5.svg')
