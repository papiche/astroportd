//! Virement Ğ1 **hors de la station** : signé avec une clé de la station, mais sans passer par son pool RPC, donc sans
//! intention notée. C'est ce que ferait un voleur de clé : le rapprochement (`g1_intents`) doit le dénoncer.
//! Laboratoire seulement (`docs/design/LAB_QEMU.md` § 8) ; remplace `gcli`.
//!
//! ```text
//! virement_hors_station <fichier .dunikey> <destinataire> <centimes> [--hosting] [--uplanet NOM] [--vider] [--rpc URL]
//! virement_hors_station - <destinataire> <centimes> --coop LIBELLÉ [--swarm-key FICHIER] [--vider] [--rpc URL]
//! ```
//!
//! - `--hosting` : signe avec le compte technique d'hébergement dérivé de la clé lue (le `.dunikey` est alors celui du
//!   MULTIPASS du Capitaine), par la même fonction que la station (`coop_wallets::hosting_seed`) ; `--uplanet` donne
//!   le nom de l'UPlanet (défaut : ORIGIN, 64 zéros). Sans `--hosting`, signe avec la clé du fichier elle-même.
//! - `--coop LIBELLÉ` : signe avec un portefeuille coopératif **partagé**, dérivé de `UPLANETNAME` comme le fait la station
//!   (`G1` pour le maître, `UPLANETNAME`, `TREASURY`, `RND`, `ASSETS`…) ; aucun fichier `.dunikey` (`-`). `--swarm-key`
//!   donne l'UPlanet Ẑen (son secret est lu dans le fichier, jamais en argument) ; sans elle, ORIGIN.
//! - `0` centime : affiche seulement l'adresse et le solde (pour vérifier la dérivation avant d'envoyer).
//! - `--vider` : autorise le compte à passer sous le dépôt existentiel (sinon le virement le refuse).
//!
//! La clé n'est jamais lue en argument, seulement dans le fichier : elle n'apparaît pas dans la liste des processus.

use std::error::Error;
use std::str::FromStr;

use astro_core::formula::{FormulaInput, KeyFormula};
use astro_duniter::{Account, Amount, Chain, Ed25519Signer, SubxtChain, TransferMode};
use astro_lifecycle::dunikey::Dunikey;

const USAGE: &str = "virement_hors_station <fichier .dunikey | -> <destinataire> <centimes> [--hosting] [--uplanet NOM] [--coop LIBELLÉ] [--swarm-key FICHIER] [--vider] [--rpc URL]";

fn g1(cents: u64) -> String {
    format!("{},{:02} Ğ1", cents / 100, cents % 100)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (mut pos, mut hosting, mut drain, mut coop) = (Vec::new(), false, false, None::<String>);
    let mut uplanet = astroportd::init::ORIGIN_UPLANETNAME.to_owned();
    let mut rpc = "wss://g1.axiom-team.fr/ws".to_owned();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--hosting" => hosting = true,
            "--vider" => drain = true,
            "--uplanet" => uplanet = args.next().ok_or(USAGE)?,
            "--coop" => coop = Some(args.next().ok_or(USAGE)?),
            "--swarm-key" => uplanet = astroportd::init::uplanet_name_of(Some(std::path::Path::new(&args.next().ok_or(USAGE)?)))?,
            "--rpc" => rpc = args.next().ok_or(USAGE)?,
            _ => pos.push(a),
        }
    }
    let [file, dest, cents] = <[String; 3]>::try_from(pos).map_err(|_| USAGE)?;
    let cents: u64 = cents.parse().map_err(|_| "centimes : un entier")?;

    let signer = match coop {
        // Même formule que `coop_wallets::derive` : `<UPLANETNAME>[.<suffixe>]`.
        Some(label) => {
            let suffix = (label != "UPLANETNAME").then_some(label.as_str());
            let input = FormulaInput { salt: "", pepper: "", uplanet_name: &uplanet, coop_suffix: suffix };
            let seed = KeyFormula::CoopPrefix.credentials(&input)?.seed()?;
            Ed25519Signer::from_seed(*seed.ed25519_secret_seed())
        }
        None => {
            let key = Dunikey::parse(&std::fs::read_to_string(&file)?).map_err(|e| format!("{file} : {e}"))?;
            let seed = key.ed25519_seed();
            if hosting { Ed25519Signer::from_seed(astroportd::coop_wallets::hosting_seed(&seed, &uplanet)?) } else { Ed25519Signer::from_seed(*seed) }
        }
    };

    let chain = SubxtChain::connect(&rpc).await?;
    let before = chain.balance(&signer.account()).await?;
    println!("émetteur : {} ({} au total, {} transférables)", signer.account().ss58(), g1(before.total.0), g1(before.transferable.0));
    if cents == 0 {
        return Ok(());
    }
    let dest = Account::from_str(&dest).map_err(|e| format!("destinataire : {e}"))?;
    let mode = if drain { TransferMode::AllowDeath } else { TransferMode::KeepAlive };
    let out = chain.transfer(&signer, &dest, Amount(cents), mode, Some("LAB:virement-hors-station")).await?;
    println!("envoyé : {} vers {} (bloc {})", g1(out.transferred.0), dest.ss58(), hex::encode(out.block_hash));
    Ok(())
}
