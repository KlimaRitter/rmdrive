"""Build pages in the reMarkable v6 format, for tests."""

import io
from uuid import uuid4

from rmscene import scene_items as si
from rmscene.crdt_sequence import CrdtSequence, CrdtSequenceItem
from rmscene.scene_stream import (AuthorIdsBlock, MigrationInfoBlock, PageInfoBlock,
                                  SceneGlyphItemBlock, SceneGroupItemBlock,
                                  SceneLineItemBlock, SceneTreeBlock, TreeNodeBlock,
                                  RootTextBlock, write_blocks)
from rmscene.tagged_block_common import CrdtId, LwwValue


def line(points, tool=si.Pen.FINELINER_2, color=si.PenColor.BLACK, thickness=2.0):
    return si.Line(color=color, tool=tool,
                   points=[si.Point(x, y, 10, 0, 8, 100) for x, y in points],
                   thickness_scale=thickness, starting_length=0.0)


def glyph(rects, text='highlighted'):
    return si.GlyphRange(start=0, length=len(text), text=text, color=si.PenColor.YELLOW,
                         rectangles=[si.Rectangle(*r) for r in rects])


def page(items=(), text=None, style=si.ParagraphStyle.PLAIN, anchor=None):
    """Return the bytes of a v6 page holding `items` (Lines and GlyphRanges)
    on one layer, and optionally typed `text` whose first paragraph has
    `style`.  With `anchor` = (anchor id, origin x), the items sit in a group
    anchored there, as the tablet does when drawing next to text."""
    def blocks():
        yield AuthorIdsBlock(author_uuids={1: uuid4()})
        yield MigrationInfoBlock(migration_id=CrdtId(1, 1), is_device=True)
        yield PageInfoBlock(loads_count=1, merges_count=0,
                            text_chars_count=len(text or '') + 1, text_lines_count=1)
        yield SceneTreeBlock(tree_id=CrdtId(0, 11), node_id=CrdtId(0, 0),
                             is_update=True, parent_id=CrdtId(0, 1))
        if text:
            yield RootTextBlock(block_id=CrdtId(0, 0), value=si.Text(
                items=CrdtSequence([CrdtSequenceItem(
                    item_id=CrdtId(1, 16), left_id=CrdtId(0, 0), right_id=CrdtId(0, 0),
                    deleted_length=0, value=text)]),
                styles={CrdtId(0, 0): LwwValue(timestamp=CrdtId(1, 15), value=style)},
                pos_x=-468.0, pos_y=234.0, width=936.0))
        yield TreeNodeBlock(si.Group(node_id=CrdtId(0, 1)))
        yield TreeNodeBlock(si.Group(node_id=CrdtId(0, 11),
                                     label=LwwValue(timestamp=CrdtId(0, 12), value='Layer 1')))
        yield SceneGroupItemBlock(parent_id=CrdtId(0, 1), item=CrdtSequenceItem(
            item_id=CrdtId(0, 13), left_id=CrdtId(0, 0), right_id=CrdtId(0, 0),
            deleted_length=0, value=CrdtId(0, 11)))
        parent = CrdtId(0, 11)
        if anchor is not None:
            anchor_id, origin_x = anchor
            yield SceneTreeBlock(tree_id=CrdtId(0, 21), node_id=CrdtId(0, 0),
                                 is_update=True, parent_id=CrdtId(0, 11))
            yield TreeNodeBlock(si.Group(
                node_id=CrdtId(0, 21),
                anchor_id=LwwValue(timestamp=CrdtId(0, 22), value=anchor_id),
                anchor_type=LwwValue(timestamp=CrdtId(0, 22), value=2),
                anchor_threshold=LwwValue(timestamp=CrdtId(0, 22), value=35.7),
                anchor_origin_x=LwwValue(timestamp=CrdtId(0, 22), value=origin_x)))
            yield SceneGroupItemBlock(parent_id=CrdtId(0, 11), item=CrdtSequenceItem(
                item_id=CrdtId(0, 23), left_id=CrdtId(0, 0), right_id=CrdtId(0, 0),
                deleted_length=0, value=CrdtId(0, 21)))
            parent = CrdtId(0, 21)
        left = CrdtId(0, 0)
        for i, item in enumerate(items):
            item_id = CrdtId(1, 100 + i)
            block = SceneGlyphItemBlock if isinstance(item, si.GlyphRange) else SceneLineItemBlock
            yield block(parent_id=parent, item=CrdtSequenceItem(
                item_id=item_id, left_id=left, right_id=CrdtId(0, 0),
                deleted_length=0, value=item))
            left = item_id

    buf = io.BytesIO()
    write_blocks(buf, blocks(), options={'version': '3.1'})
    return buf.getvalue()
