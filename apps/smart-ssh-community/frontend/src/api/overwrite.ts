import { sftpOverwritePreview } from "./api";
import type { ConfirmedOverwriteDto } from "./types";

/** The preview to hand to the upload; for a target that is gone meanwhile,
 * one that promises nothing (it is then created). */
export async function confirmedOverwrite(
  sessionId: string,
  path: string,
  elevatedUser: string | null,
): Promise<ConfirmedOverwriteDto> {
  return (await sftpOverwritePreview(sessionId, path, elevatedUser)) ?? { linkTarget: null, inPlace: false };
}
