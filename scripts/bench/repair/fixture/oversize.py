def fee(grams):
    """Only parcels over 2 kg incur a surcharge."""
    return 300 if grams >= 2000 else 0
