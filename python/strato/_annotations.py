"""Runtime identity decorators understood by the Strato analyzer."""

from typing import Callable, Optional, TypeVar, Union, overload

F = TypeVar("F", bound=Callable[..., object])


@overload
def blocking(func: F) -> F: ...


@overload
def blocking(*, reason: str) -> Callable[[F], F]: ...


def blocking(
    func: Optional[F] = None, *, reason: Optional[str] = None
) -> Union[F, Callable[[F], F]]:
    """Declare a blocking operation with an optional static explanation."""
    def identity(wrapped: F) -> F:
        return wrapped

    return identity if func is None else func


def non_blocking(func: F) -> F:
    """Stop propagation through this function."""
    return func


@overload
def unblocker(func: F) -> F: ...


@overload
def unblocker(*, callable_param: Union[int, str] = 0) -> Callable[[F], F]: ...


def unblocker(
    func: Optional[F] = None, *, callable_param: Union[int, str] = 0
) -> Union[F, Callable[[F], F]]:
    """Declare which callback the wrapper offloads, without changing runtime behavior."""
    def identity(wrapped: F) -> F:
        return wrapped

    return identity if func is None else func
