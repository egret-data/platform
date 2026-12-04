class ApiError(Exception):
    """An error the server answers with `{error, code}` and `status`."""

    def __init__(self, status, code, message):
        super().__init__(message)
        self.status = status
        self.code = code
        self.message = message
