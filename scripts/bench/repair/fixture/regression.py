"""Run the boundary and both neighbors against the real module."""


def failures(name):
    if name == "shipping":
        from shipping import fee
        cases = [(4999, 499), (5000, 0), (5001, 0)]
    else:
        from oversize import fee
        cases = [(1999, 0), (2000, 0), (2001, 300)]
    return [[x, expected, fee(x)] for x, expected in cases if fee(x) != expected]
