# Copyright 2020-2021 Robert Schroll
# This file is part of rM Drive and is distributed under the MIT license.

import errno
import functools
import logging

import trio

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
    is_pyfuse3 = True

    def async_op(afunc):
        return _guard(afunc)

except ImportError:
    try:
        import llfuse as fuse
        is_pyfuse3 = False

        def async_op(afunc):
            @functools.wraps(afunc)
            def decorated(*args, **kw):
                async def runner():
                    return await _guard(afunc)(*args, **kw)
                return trio.run(runner)
            return decorated

        # llfuse doesn't have a FileInfo object.  llfuse just expects a file
        # handle to be returned in those places FileInfo is used in pyfuse3.
        fuse.FileInfo = lambda fh, **kw: fh

    except ImportError:
        raise RuntimeError('Need pyfuse3 or llfuse installed')
