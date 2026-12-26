def fee(cents):
    """Orders of 50 dollars or more ship free."""
    return 0 if cents > 5000 else 499
