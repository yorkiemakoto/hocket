// Called in a separate, base-only DSH process. Its stdout is a private pipe.
// The parent keeps only the difference. This endpoint cannot itemize requests.
export const name = "balance";
export const inject = ["credentials"];

export function apply(ctx) {
  setImmediate(async () => {
    try {
      const key = await ctx.credentials.resolve("DEEPSEEK_API_KEY");
      if (!key) throw Error("DeepSeek API key not configured in DSH");
      const response = await fetch("https://api.deepseek.com/user/balance", {
        headers: { Authorization: "Bearer " + key.value },
        redirect: "error",
        signal: AbortSignal.timeout(10000),
      });
      const data = await response.json();
      const info = data.balance_infos?.find((x) => x.currency === "CNY");
      if (response.ok && data.is_available && info) {
        process.stdout.write("CNY " + info.total_balance + "\n", () => process.exit(0));
        return;
      }
    } catch {
      // No credentials, balances or raw HTTP diagnostics in the logs.
    }
    process.exit(1);
  });
}
