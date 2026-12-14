"""Runtime identity decorators understood by the Strato analyzer."""

from typing import Callable, Optional, TypeVar, Union, overload

F = TypeVar("F", bound=Callable[..., object])


def blocking(func: F) -> F:
    """Mark a function as blocking."""
    return func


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
