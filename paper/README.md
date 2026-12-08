# Paper

*Episodes, Not Telemetry: An Open-Source Observability Knowledge Graph for Root-Cause Analysis, and Where It Fails.*

The built PDF is [`docs/ograph-paper.pdf`](../docs/ograph-paper.pdf).

Build it with [tectonic](https://tectonic-typesetting.github.io/) or pdflatex and bibtex:

```sh
tectonic -X compile paper/main.tex
cp paper/main.pdf docs/ograph-paper.pdf
```

`figures/make_figures.py` draws every chart from numbers under `docs/evidence/`, each named next to its value. It needs matplotlib, plus a light-mode screenshot of `ograph lab` on the demo for Figure 4:

```sh
python paper/figures/make_figures.py LAB_SCREENSHOT.png
```
