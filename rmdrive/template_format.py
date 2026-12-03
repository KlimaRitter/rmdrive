# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Drawing page templates in the reMarkable `.template` format.

Since software 3.x, the tablet describes its page templates as JSON:
named constants, then items that are paths, text, or groups whose children
repeat across or down the page.  Numbers can be written as small formulas,
such as "templateWidth / 2 - templateHeight / 2" or
"templateWidth > mobileMaxWidth ? 270 : mobileBoxOffsetY".

This module reads that format and draws it on a reportlab canvas whose units
are screen pixels with y pointing down.  Formulas are evaluated by a small
parser of our own; template files are never run as code.
"""

import json
import logging
import math
import re

log = logging.getLogger(__name__)

MAX_TILES = 20000  # Guards against templates that would repeat endlessly


class TemplateError(Exception):
    pass


# Formulas ---------------------------------------------------------------------------

_TOKEN = re.compile(r'\s*(?:(\d+\.?\d*|\.\d+)|([A-Za-z_][A-Za-z_0-9]*)|'
                    r'(==|!=|>=|<=|&&|\|\||[-+*/%()<>?:!]))')


def _tokenize(text):
    tokens, pos = [], 0
    text = text.rstrip()
    while pos < len(text):
        m = _TOKEN.match(text, pos)
        if not m:
            raise TemplateError(f'Cannot read formula {text!r}')
        number, name, op = m.groups()
        tokens.append(('num', float(number)) if number else
                      ('name', name) if name else ('op', op))
        pos = m.end()
    return tokens


class _Parser:
    """Recursive-descent evaluator: ternary, ||, &&, comparisons, + -, * / %,
    unary - and !, parentheses, numbers and names."""

    def __init__(self, text, env):
        self.tokens = _tokenize(text)
        self.i = 0
        self.env = env
        self.text = text

    def peek(self):
        return self.tokens[self.i] if self.i < len(self.tokens) else (None, None)

    def take(self, op=None):
        tok = self.peek()
        if op is not None and tok != ('op', op):
            raise TemplateError(f'Expected {op!r} in formula {self.text!r}')
        self.i += 1
        return tok

    def parse(self):
        value = self.ternary()
        if self.i != len(self.tokens):
            raise TemplateError(f'Unexpected text in formula {self.text!r}')
        return value

    def ternary(self):
        cond = self.logic_or()
        if self.peek() == ('op', '?'):
            self.take()
            a = self.ternary()
            self.take(':')
            b = self.ternary()
            return a if cond else b
        return cond

    def logic_or(self):
        value = self.logic_and()
        while self.peek() == ('op', '||'):
            self.take()
            right = self.logic_and()
            value = bool(value) or bool(right)
        return value

    def logic_and(self):
        value = self.compare()
        while self.peek() == ('op', '&&'):
            self.take()
            right = self.compare()
            value = bool(value) and bool(right)
        return value

    def compare(self):
        value = self.additive()
        ops = {'<': lambda a, b: a < b, '>': lambda a, b: a > b, '<=': lambda a, b: a <= b,
               '>=': lambda a, b: a >= b, '==': lambda a, b: a == b, '!=': lambda a, b: a != b}
        while self.peek()[0] == 'op' and self.peek()[1] in ops:
            op = self.take()[1]
            value = ops[op](value, self.additive())
        return value

    def additive(self):
        value = self.multiplicative()
        while self.peek() in (('op', '+'), ('op', '-')):
            op = self.take()[1]
            right = self.multiplicative()
            value = value + right if op == '+' else value - right
        return value

    def multiplicative(self):
        value = self.unary()
        while self.peek() in (('op', '*'), ('op', '/'), ('op', '%')):
            op = self.take()[1]
            right = self.unary()
            if op == '*':
                value = value * right
            elif right == 0:
                value = 0.0
            else:
                value = value / right if op == '/' else value % right
        return value

    def unary(self):
        if self.peek() == ('op', '-'):
            self.take()
            return -self.unary()
        if self.peek() == ('op', '+'):
            self.take()
            return self.unary()
        if self.peek() == ('op', '!'):
            self.take()
            return not self.unary()
        return self.atom()

    def atom(self):
        kind, value = self.take()
        if kind == 'num':
            return value
        if kind == 'name':
            if value in ('true', 'false'):
                return value == 'true'
            if value not in self.env:
                raise TemplateError(f'Unknown name {value!r} in formula {self.text!r}')
            return self.env[value]
        if (kind, value) == ('op', '('):
            inner = self.ternary()
            self.take(')')
            return inner
        raise TemplateError(f'Unexpected {value!r} in formula {self.text!r}')


def evaluate(value, env):
    """The value of a number or formula."""
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return float(value)
    if isinstance(value, str):
        return _Parser(value, env).parse()
    raise TemplateError(f'Unexpected value {value!r}')


# Drawing ------------------------------------------------------------------------------

def load(path):
    with open(path, encoding='utf-8') as f:
        data = json.load(f)
    if not isinstance(data, dict) or not isinstance(data.get('items'), list):
        raise TemplateError(f'{path} is not a template')
    return data


def _colour(text, default):
    if not isinstance(text, str) or not text.startswith('#'):
        return default
    h = text[1:]
    try:
        if len(h) in (6, 8):
            r, g, b = (int(h[i:i + 2], 16) / 255 for i in (0, 2, 4))
            a = int(h[6:8], 16) / 255 if len(h) == 8 else 1.0
            return r, g, b, a
    except ValueError:
        pass
    return default


class _Drawer:

    def __init__(self, canvas, template, width, height, page_height, alpha):
        self.c = canvas
        self.alpha = alpha
        self.area_bottom = page_height
        self.width = width
        self.tiles = 0
        env = {'templateWidth': float(width), 'templateHeight': float(height),
               'paperOriginX': width / 2 - height / 2}
        for constant in template.get('constants', []):
            for name, value in constant.items():
                env[name] = evaluate(value, env)
        self.env = env

    def draw(self, items):
        env = dict(self.env, parentWidth=self.env['templateWidth'],
                   parentHeight=self.env['templateHeight'])
        for item in items:
            self.item(item, env, 0.0, 0.0)

    def item(self, item, env, ox, oy):
        kind = item.get('type')
        if kind == 'group':
            self.group(item, env, ox, oy)
        elif kind == 'path':
            self.path(item, env, ox, oy)
        elif kind == 'text':
            self.text(item, env, ox, oy)

    def _positions(self, spec, start, step, low, high, env):
        """Tile positions along one axis for a repeat spec."""
        if spec is None:
            return [start]
        if isinstance(spec, str) and spec in ('down', 'right', 'up', 'left', 'infinite'):
            if step <= 0.5:
                return [start]
            first, last = start, start
            if spec in ('down', 'right', 'infinite'):
                last = start + math.floor((high - start) / step) * step
            if spec in ('up', 'left', 'infinite'):
                first = start - math.ceil((start - low) / step) * step
            count = int(round((last - first) / step)) + 1
            return [first + i * step for i in range(max(count, 0))]
        count = int(evaluate(spec, env))
        return [start + i * step for i in range(max(count, 0))]

    def group(self, item, env, ox, oy):
        box = item.get('boundingBox') or {}
        x = ox + evaluate(box.get('x', 0), env)
        y = oy + evaluate(box.get('y', 0), env)
        w = evaluate(box.get('width', env['parentWidth']), env)
        h = evaluate(box.get('height', env['parentHeight']), env)
        repeat = item.get('repeat') or {}
        xs = self._positions(repeat.get('columns'), x, w, 0.0, self.width, env)
        ys = self._positions(repeat.get('rows'), y, h, 0.0, self.area_bottom, env)
        child_env = dict(env, parentWidth=w, parentHeight=h)
        for ty in ys:
            for tx in xs:
                self.tiles += 1
                if self.tiles > MAX_TILES:
                    raise TemplateError('Template repeats too often')
                for child in item.get('children', []):
                    self.item(child, child_env, tx, ty)

    def path(self, item, env, ox, oy):
        data = item.get('data') or []
        p = self.c.beginPath()
        i, have_points = 0, False

        def num():
            nonlocal i
            value = evaluate(data[i], env)
            i += 1
            return value

        while i < len(data):
            cmd = data[i]
            i += 1
            if cmd == 'M':
                x, y = num(), num()
                p.moveTo(ox + x, oy + y)
            elif cmd == 'L':
                x, y = num(), num()
                p.lineTo(ox + x, oy + y)
                have_points = True
            elif cmd == 'C':
                x1, y1, x2, y2, x, y = (num() for _ in range(6))
                p.curveTo(ox + x1, oy + y1, ox + x2, oy + y2, ox + x, oy + y)
                have_points = True
            elif cmd == 'Z':
                p.close()
            else:
                raise TemplateError(f'Unsupported path command {cmd!r}')
        if not have_points:
            return
        stroke = _colour(item.get('strokeColor'), (0, 0, 0, 1))
        fill = _colour(item.get('fillColor'), None)
        do_stroke = stroke[3] > 0
        do_fill = fill is not None and fill[3] > 0
        if do_stroke:
            self.c.setStrokeColorRGB(*stroke[:3])
            self.c.setStrokeAlpha(stroke[3] * self.alpha)
            self.c.setLineWidth(max(float(evaluate(item.get('strokeWidth', 1), env)), 1.0))
        if do_fill:
            self.c.setFillColorRGB(*fill[:3])
            self.c.setFillAlpha(fill[3] * self.alpha)
        if do_stroke or do_fill:
            self.c.drawPath(p, stroke=int(do_stroke), fill=int(do_fill))

    def text(self, item, env, ox, oy):
        text = item.get('text')
        if not isinstance(text, str) or not text:
            return
        size = float(evaluate(item.get('fontSize', 24), env))
        from reportlab.pdfbase.pdfmetrics import stringWidth
        # Positions may depend on the text's own size, e.g. to centre it
        env = dict(env, textWidth=stringWidth(text, 'Helvetica', size), textHeight=size)
        pos = item.get('position') or {}
        x = ox + evaluate(pos.get('x', 0), env)
        y = oy + evaluate(pos.get('y', 0), env)
        self.c.saveState()
        self.c.setFillColorRGB(0, 0, 0)
        self.c.setFillAlpha(self.alpha)
        # Positions are the top left of the text; the canvas has y down
        self.c.translate(x, y + size * 0.8)
        self.c.scale(1, -1)
        self.c.setFont('Helvetica', size)
        self.c.drawString(0, 0, text)
        self.c.restoreState()


def draw(canvas, template, width, height, page_height=None, alpha=0.3):
    """Draw `template` (parsed JSON) on `canvas`, whose origin is the template's
    top left, in screen pixels with y down.  `width` and `height` are the
    template's size; `page_height` may be larger, for long notebook pages."""
    canvas.saveState()
    clip = canvas.beginPath()
    clip.rect(0, 0, width, page_height or height)
    canvas.clipPath(clip, stroke=0, fill=0)
    try:
        _Drawer(canvas, template, width, height, page_height or height, alpha).draw(
            template['items'])
    finally:
        canvas.restoreState()
