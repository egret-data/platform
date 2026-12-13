class ApiError(Exception):
    """An error the server answers with `{error, code}` and `status`."""

    def __init__(self, status, code, message, extra=None):
        super().__init__(message)
        self.extra = extra or {}
        self.status = status
        self.code = code
        self.message = message
