# Paper

*Episodes, Not Telemetry: An Open-Source Observability Knowledge Graph for Root-Cause Analysis, and Where It Fails.*

The built PDF is [`docs/ograph-paper.pdf`](../docs/ograph-paper.pdf). It is archived on Zenodo as [doi:10.5281/zenodo.25025793](https://doi.org/10.5281/zenodo.25025793); cite it as

```bibtex
@misc{suarez2026episodes,
  author    = {Suarez, Juan},
  title     = {Episodes, Not Telemetry: An Open-Source Observability Knowledge Graph for Root-Cause Analysis, and Where It Fails},
  year      = {2026},
  publisher = {Zenodo},
  doi       = {10.5281/zenodo.25025793},
  url       = {https://doi.org/10.5281/zenodo.25025793}
}
```

Build it with [tectonic](https://tectonic-typesetting.github.io/) or pdflatex and bibtex:

```sh
tectonic -X compile paper/main.tex
cp paper/main.pdf docs/ograph-paper.pdf
```

`figures/make_figures.py` draws every chart from numbers under `docs/evidence/`, each named next to its value. It needs matplotlib, plus a light-mode screenshot of `ograph lab` on the demo for Figure 4:

```sh
python paper/figures/make_figures.py LAB_SCREENSHOT.png
```
