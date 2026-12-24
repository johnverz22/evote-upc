import { useEffect } from "react";
import { Button } from "../ui/Button";
import { Card } from "../ui/Card";
import { Screen } from "./Screen";
import { RECEIPT_MS, type SavedReceipt } from "./storage";

/** The inclusion code and its QR. It says nothing about the choice. */
export function Receipt({ receipt, onDone }: { receipt: SavedReceipt; onDone: () => void }) {
  useEffect(() => {
    const timer = window.setTimeout(onDone, Math.max(0, receipt.at + RECEIPT_MS - Date.now()));
    return () => window.clearTimeout(timer);
  }, [receipt, onDone]);
  return (
    <Screen
      title="Your vote is in"
      lead="Screenshot this screen if you want to check it later. It closes after 1 minute."
    >
      <Card className="grid justify-items-center gap-4 border-dashed text-center">
        {/* An image, so nothing inside the SVG can run. */}
        <img
          src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(receipt.qr_svg)}`}
          alt="Receipt QR code"
          className="size-48 bg-white p-2"
        />
        {/* Spaced in groups for reading; copying gives the unbroken code. */}
        <p className="flex flex-wrap justify-center gap-x-2 font-mono text-xl font-bold">
          {receipt.inclusion_code.match(/.{1,4}/g)?.map((group, i) => (
            <span key={i}>{group}</span>
          ))}
        </p>
      </Card>
      <Button className="w-full text-lg" onClick={onDone}>
        Done
      </Button>
    </Screen>
  );
}
