"""A genuine SFTP protocol server over stdin/stdout, without TCP or SSH.

Used to independently test file operations when loopback sockets are unavailable.
It does NOT validate SSH authentication or connection multiplexing.
"""

import errno
import os
from pathlib import Path
import posixpath
import sys

import paramiko


class Handle(paramiko.SFTPHandle):
    def chattr(self, attr):
        try:
            if attr.st_mode is not None:
                os.fchmod(self.writefile.fileno(), attr.st_mode)
            return paramiko.SFTP_OK
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)


class Files(paramiko.SFTPServerInterface):
    def __init__(self, server, *, root):
        super().__init__(server)
        self.root = Path(root)

    def local(self, path):
        candidate = self.root / posixpath.normpath("/" + path).lstrip("/")
        if not candidate.resolve().is_relative_to(self.root.resolve()):
            raise PermissionError(errno.EACCES, "Outside fixture root")
        return candidate

    def canonicalize(self, path):
        return (
            "/" + str(self.local(path).resolve().relative_to(self.root.resolve()))
            if path not in ("", ".", "/")
            else "/"
        )

    def list_folder(self, path):
        try:
            result = []
            for entry in self.local(path).iterdir():
                result.append(paramiko.SFTPAttributes.from_stat(entry.lstat(), entry.name))
            return result
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def stat(self, path):
        try:
            return paramiko.SFTPAttributes.from_stat(self.local(path).stat())
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def lstat(self, path):
        try:
            return paramiko.SFTPAttributes.from_stat(self.local(path).lstat())
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def open(self, path, flags, attr):
        try:
            handle = Handle(flags)
            fd = os.open(self.local(path), flags, attr.st_mode or 0o600)
            mode = "r+b" if flags & os.O_RDWR else "wb" if flags & os.O_WRONLY else "rb"
            stream = os.fdopen(fd, mode)
            if flags & (os.O_WRONLY | os.O_RDWR):
                handle.writefile = stream
            if not flags & os.O_WRONLY:
                handle.readfile = stream
            return handle
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def remove(self, path):
        try:
            self.local(path).unlink()
            return paramiko.SFTP_OK
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def rename(self, old, new):
        try:
            os.link(self.local(old), self.local(new))
            self.local(old).unlink()
            return paramiko.SFTP_OK
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def posix_rename(self, old, new):
        try:
            os.replace(self.local(old), self.local(new))
            return paramiko.SFTP_OK
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)


class Server(paramiko.SFTPServer):
    def _send_server_version(self):
        kind, data = self._read_packet()
        if kind != paramiko.sftp.CMD_INIT:
            raise paramiko.SFTPError("Expected INIT")
        message = paramiko.Message()
        message.add_int(3)
        if "--no-posix-rename" not in sys.argv:
            message.add_string("posix-rename@openssh.com")
            message.add_string("1")
        self._send_packet(paramiko.sftp.CMD_VERSION, message)
        return int.from_bytes(data[:4], "big")


class StdioChannel:
    def get_transport(self):
        return self

    def get_log_channel(self):
        return "stdio-fixture"

    def get_hexdump(self):
        return False

    def get_name(self):
        return "stdio"

    def recv(self, size):
        return os.read(sys.stdin.fileno(), size)

    def send(self, data):
        return os.write(sys.stdout.fileno(), data)

    def close(self):
        pass


if __name__ == "__main__":
    channel = StdioChannel()
    server = Server(channel, "sftp", paramiko.ServerInterface(), Files, root=sys.argv[1])
    try:
        server.start_subsystem("sftp", channel, channel)
    finally:
        server.finish_subsystem()
