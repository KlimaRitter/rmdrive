# Original RMfuse code: Copyright 2020-2021 Robert Schroll, MIT license
# (see LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

import errno
import functools
import logging

log = logging.getLogger(__name__)


def _guard(afunc):
    """Turn unexpected errors into an I/O error for that one operation, with
    the traceback in the log, instead of upsetting the FUSE main loop."""
    @functools.wraps(afunc)
    async def guarded(*args, **kw):
        try:
            return await afunc(*args, **kw)
        except fuse.FUSEError:
            raise
        except Exception:
            log.exception(f'Error in {afunc.__name__}')
            raise fuse.FUSEError(errno.EIO)
    return guarded


try:
    import pyfuse3 as fuse
except ImportError:
    raise RuntimeError('rM Drive needs pyfuse3 (and FUSE 3) installed')


def async_op(afunc):
    return _guard(afunc)
